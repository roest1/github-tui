//! Full-width scrollable in-TUI viewer for PR diffs, changed files, full CI
//! logs, and READMEs.
//!
//! Replaces `Flow::Detach` (`gh pr diff`, `less -R`, external `nvim`) so
//! reading diffs, logs, and docs stays inside `github-tui` with native
//! `j`/`k`/`gg`/`G`/`ctrl-d`/`ctrl-u` motion and `/` live filtering.
//!
//! A line too long for the screen goes on under itself. It was cut at the edge,
//! with no way to see the rest, which in a diff is the half that changed. So a
//! ROW here is not a LINE, and everything that counts (the jump between files,
//! "line x of y") goes through `Rows` to say which it means.

use std::collections::HashMap;
use std::sync::Arc;

use tui_core::{nav::Action, width::width, Flow, Pane, Row, Screen, Split, Tick};

use crate::gh::{Fetcher, Got, Maybe, Req};
use crate::paint::{idx, BOLD, DIM, GRN, OFF, ORG, PUR, RED};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Unified git diff: colorized file headers, hunks, additions, deletions.
    Diff,
    /// Plain text lines (file lists, raw text).
    Plain,
}

enum Source {
    Static(Vec<String>),
    Fetch {
        fetch: Arc<Fetcher>,
        req: Req,
        epoch_seen: u64,
        format: Format,
        state: Maybe<Vec<String>>,
    },
}

/// The lines as they are drawn, at one width.
#[derive(Default)]
struct Rows {
    /// The width they were wrapped to. `None` before the first time, and after
    /// the lines change.
    cells: Option<usize>,
    text: Vec<String>,
    /// Which line each row is part of.
    line: Vec<usize>,
    /// The lines that are more than one row, whole, for `/`. A word the wrap
    /// went through was not found, and a line that was came back in part.
    whole: HashMap<usize, Arc<str>>,
}

impl Rows {
    fn of(lines: &[String], cells: usize) -> Self {
        let mut rows = Self {
            cells: Some(cells),
            ..Self::default()
        };
        for (n, line) in lines.iter().enumerate() {
            let pieces = wrap_styled(line, cells);
            if pieces.len() > 1 {
                rows.whole.insert(n, line.as_str().into());
            }
            for piece in pieces {
                rows.text.push(piece);
                rows.line.push(n);
            }
        }
        rows
    }

    fn drawn(&self) -> Vec<Row> {
        self.text
            .iter()
            .zip(&self.line)
            .map(|(text, n)| match self.whole.get(n) {
                Some(whole) => Row::leaf(text).part_of(Arc::clone(whole)),
                None => Row::leaf(text),
            })
            .collect()
    }

    /// The first row of `line`.
    fn first(&self, line: usize) -> usize {
        self.line.partition_point(|l| *l < line)
    }
}

/// `line` in pieces of at most `cells`, each with the colors it was in the
/// middle of. Cut where it has to be and not at a space: what is read here is
/// code and logs, where the spaces are part of it.
fn wrap_styled(line: &str, cells: usize) -> Vec<String> {
    let cells = cells.max(8);
    if width(line) <= cells {
        return vec![line.to_string()];
    }
    let (mut out, mut piece, mut style) = (Vec::new(), String::new(), String::new());
    // What `piece` shows, which is what is measured: whole, because a character
    // can change how wide the one before it is.
    let mut shows = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            let mut sgr = String::from(c);
            for e in chars.by_ref() {
                sgr.push(e);
                if e == 'm' {
                    break;
                }
            }
            piece.push_str(&sgr);
            if matches!(sgr.as_str(), "\x1b[0m" | "\x1b[m") {
                style.clear();
            } else {
                style.push_str(&sgr);
            }
            continue;
        }
        shows.push(c);
        if width(&shows) > cells && width(c.encode_utf8(&mut [0; 4])) > 0 {
            if !style.is_empty() {
                piece.push_str(OFF);
            }
            out.push(std::mem::replace(&mut piece, style.clone()));
            shows = c.to_string();
        }
        piece.push(c);
    }
    out.push(piece);
    out
}

/// How wide a row may be. Asked of the terminal, because a full-width screen is
/// never told: only a pane is.
fn room() -> usize {
    match tui_core::term::Terminal::size() {
        Ok((cols, _)) if cols > 0 && !cfg!(test) => tui_core::app::full_label_cells(cols) as usize,
        _ => 80,
    }
}

pub struct Viewer {
    title: String,
    url: Option<String>,
    source: Source,
    rows: Rows,
    /// A row, not a line.
    sel: usize,
    status: String,
}

impl Viewer {
    /// Open the viewer on lines that are already formatted (e.g. ANSI-styled
    /// CI logs or rendered README markdown).
    pub fn from_lines(title: impl Into<String>, lines: Vec<String>, url: Option<String>) -> Self {
        Self {
            title: title.into(),
            url,
            source: Source::Static(lines),
            rows: Rows::default(),
            sel: 0,
            status: String::new(),
        }
    }

    /// Open the viewer on an async `gh` subcommand (e.g. `gh pr diff`).
    pub fn from_cmd(
        title: impl Into<String>,
        args: Vec<String>,
        format: Format,
        url: Option<String>,
        fetch: Arc<Fetcher>,
    ) -> Self {
        let req = Req::Text { args };
        // `refresh`, not `request`: a diff the fetcher remembers is from before
        // the last push, and approving from it approves what nobody has read.
        fetch.refresh(req.clone());
        let mut me = Self {
            title: title.into(),
            url,
            source: Source::Fetch {
                epoch_seen: fetch.epoch(),
                fetch,
                req,
                format,
                state: Maybe::Waiting,
            },
            rows: Rows::default(),
            sel: 0,
            status: String::new(),
        };
        me.sync();
        me
    }

    fn sync(&mut self) {
        let Source::Fetch {
            fetch,
            req,
            format,
            state,
            ..
        } = &mut self.source
        else {
            return;
        };
        *state = match fetch.get(req) {
            // What is there is the last answer, not the one asked for.
            _ if fetch.flying(req) => Maybe::Waiting,
            Some(Got::Log(text)) => Maybe::Got(format_text(&text, *format)),
            Some(Got::Failed(why)) => Maybe::Cannot(why),
            Some(Got::Denied(d)) => Maybe::Cannot(crate::runs::denied(&d)),
            _ => Maybe::Waiting,
        };
        self.rows.cells = None;
    }

    /// Wrap to `cells`, unless that is how they are. True when the rows are
    /// other rows now and `sel` has been moved to stay on the line it was on.
    fn wrap_to(&mut self, cells: usize) -> bool {
        if self.rows.cells == Some(cells) {
            return false;
        }
        let Some(lines) = self.lines() else {
            return false;
        };
        let next = Rows::of(lines, cells);
        let was = self.rows.line.get(self.sel).copied();
        let had = std::mem::replace(&mut self.rows, next);
        match was {
            Some(line) if had.line != self.rows.line => {
                self.sel = self.rows.first(line);
                true
            }
            _ => false,
        }
    }

    fn lines(&self) -> Option<&[String]> {
        match &self.source {
            Source::Static(lines) => Some(lines),
            Source::Fetch {
                state: Maybe::Got(lines),
                ..
            } => Some(lines),
            _ => None,
        }
    }

    fn is_diff(&self) -> bool {
        matches!(
            self.source,
            Source::Fetch {
                format: Format::Diff,
                ..
            }
        )
    }

    fn jump_file(&mut self, forward: bool) -> bool {
        let Some(lines) = self.lines() else {
            return false;
        };
        let is_header = |s: &str| {
            // Strip ANSI SGR prefix before checking for unified diff file header.
            let plain = strip_sgr(s);
            plain.starts_with("diff --git ")
        };
        let headers = || lines.iter().enumerate().filter(|(_, l)| is_header(l));
        let here = self.rows.line.get(self.sel).copied().unwrap_or(0);
        let target = if forward {
            headers().map(|(i, _)| i).find(|i| *i > here)
        } else {
            headers().map(|(i, _)| i).take_while(|i| *i < here).last()
        };
        if let Some(i) = target {
            self.sel = self.rows.first(i);
            true
        } else {
            false
        }
    }
}

fn format_text(text: &str, format: Format) -> Vec<String> {
    match format {
        Format::Diff => {
            // Only before a file's first hunk is a `--- ` its name. In one, it
            // is a removed line that starts with two dashes.
            let mut in_hunk = false;
            text.lines()
                .map(|l| {
                    if l.starts_with("diff --git ") {
                        in_hunk = false;
                    } else if l.starts_with("@@ ") {
                        in_hunk = true;
                    }
                    format_diff_line(l, in_hunk)
                })
                .collect()
        }
        Format::Plain => text
            .lines()
            .map(|l| crate::logs::plain(&l.replace('\t', "    ")))
            .collect(),
    }
}

fn format_diff_line(raw: &str, in_hunk: bool) -> String {
    let clean = crate::logs::plain(&raw.replace('\t', "    "));
    if clean.starts_with("diff --git ") {
        format!("{BOLD}{ORG}{clean}{OFF}")
    } else if !in_hunk && (clean.starts_with("+++ ") || clean.starts_with("--- ")) {
        format!("{BOLD}{clean}{OFF}")
    } else if clean.starts_with("@@ ") {
        format!("{PUR}{clean}{OFF}")
    } else if clean.starts_with('+') {
        format!("{GRN}{clean}{OFF}")
    } else if clean.starts_with('-') {
        format!("{RED}{clean}{OFF}")
    } else if clean.starts_with("index ")
        || clean.starts_with("old mode ")
        || clean.starts_with("new mode ")
        || clean.starts_with("new file mode ")
        || clean.starts_with("deleted file mode ")
    {
        format!("{DIM}{clean}{OFF}")
    } else {
        clean
    }
}

fn strip_sgr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for e in chars.by_ref() {
                if e == 'm' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

impl Screen for Viewer {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn split(&self) -> Split {
        Split::Full
    }

    fn focus(&mut self, sel: usize) {
        self.sel = sel;
        self.status.clear();
    }

    fn initial_sel(&self) -> usize {
        self.sel
    }

    fn tick(&mut self) -> Tick {
        let tick = match &mut self.source {
            Source::Static(_) => Tick::Idle,
            Source::Fetch {
                fetch, epoch_seen, ..
            } => {
                if fetch.landed(epoch_seen) {
                    self.sync();
                    Tick::Changed
                } else {
                    fetch.waiting()
                }
            }
        };
        // The window is another width, so every row is another row. The app has
        // to be told where the cursor's line went.
        if self.wrap_to(room()) {
            return Tick::Retarget;
        }
        tick
    }

    fn rows(&mut self) -> Vec<Row> {
        self.wrap_to(room());
        match &self.source {
            Source::Fetch {
                state: Maybe::Waiting,
                ..
            } => vec![Row::leaf("asking github\u{2026}")],
            Source::Fetch {
                state: Maybe::Cannot(why),
                ..
            } => vec![Row::leaf("could not load")
                .detail(why.clone())
                .badged("!", idx::RED)],
            _ if self.rows.text.is_empty() => vec![Row::leaf("nothing to show")],
            _ => self.rows.drawn(),
        }
    }

    fn pane(&mut self, _sel: usize, _cols: u16, _rows: u16) -> Pane {
        Pane::default()
    }

    fn on_action(&mut self, action: Action, _sel: usize) -> Flow {
        self.status.clear();
        match action {
            Action::Key('n') if self.is_diff() => {
                if self.jump_file(true) {
                    Flow::Retarget
                } else {
                    self.status = "no next file".into();
                    Flow::Dirty
                }
            }
            Action::Key('N') if self.is_diff() => {
                if self.jump_file(false) {
                    Flow::Retarget
                } else {
                    self.status = "no previous file".into();
                    Flow::Dirty
                }
            }
            Action::Key('o') => {
                if let Some(url) = &self.url {
                    self.status = crate::browse(url);
                    Flow::Dirty
                } else {
                    Flow::Continue
                }
            }
            Action::Key('r') => {
                if let Source::Fetch {
                    fetch, req, state, ..
                } = &mut self.source
                {
                    *state = Maybe::Waiting;
                    fetch.refresh(req.clone());
                    Flow::Dirty
                } else {
                    Flow::Continue
                }
            }
            _ => Flow::Continue,
        }
    }

    fn footer(&self) -> String {
        if !self.status.is_empty() {
            return self.status.clone();
        }
        let mut parts = Vec::new();
        if let Some(lines) = self.lines() {
            if !lines.is_empty() {
                let here = self.rows.line.get(self.sel).map_or(0, |l| l + 1);
                parts.push(format!("line {here} of {}", lines.len()));
            }
        }
        if self.is_diff() {
            parts.push("n/N next/prev file".into());
        }
        parts.push("/ filter".into());
        if self.url.is_some() {
            parts.push("o browser".into());
        }
        if matches!(self.source, Source::Fetch { .. }) {
            parts.push("r refresh".into());
        }
        parts.join(" \u{b7} ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_viewer_colors_hunks_and_jumps_between_files() {
        let fetch = Arc::new(Fetcher::new("roest1/dotfiles"));
        let diff = "\
diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,2 +1,3 @@
 fn a() {}
+fn b() {}
-fn old() {}
diff --git a/src/c.rs b/src/c.rs
--- a/src/c.rs
+++ b/src/c.rs
@@ -1 +1 @@
+fn c() {}
";
        let args = vec![
            "pr".into(),
            "diff".into(),
            "7".into(),
            "--repo".into(),
            "roest1/dotfiles".into(),
        ];
        let mut v = Viewer::from_cmd(
            "PR #7 diff",
            args.clone(),
            Format::Diff,
            None,
            fetch.clone(),
        );
        assert_eq!(v.rows()[0].label, "asking github\u{2026}");

        fetch.seed(Req::Text { args }, Got::Log(Arc::new(diff.into())));
        fetch.settle();
        v.sync();
        let rows = v.rows();
        assert!(rows[0].label.contains(ORG));
        assert!(rows[4].label.contains(PUR));
        assert!(rows[6].label.contains(GRN));
        assert!(rows[7].label.contains(RED));

        // `n` jumps from line 0 to the second `diff --git` header at line 8.
        assert!(matches!(v.on_action(Action::Key('n'), 0), Flow::Retarget));
        assert_eq!(v.initial_sel(), 8);
        // `N` jumps back to line 0.
        assert!(matches!(v.on_action(Action::Key('N'), 8), Flow::Retarget));
        assert_eq!(v.initial_sel(), 0);
    }

    #[test]
    fn viewer_distinguishes_failure_from_waiting() {
        let fetch = Arc::new(Fetcher::new("roest1/dotfiles"));
        let args = vec!["pr".into(), "diff".into(), "7".into()];
        let mut v = Viewer::from_cmd("diff", args.clone(), Format::Diff, None, fetch.clone());
        let waiting = v.rows()[0].label.clone();
        fetch.seed(Req::Text { args }, Got::Failed("HTTP 502".into()));
        fetch.settle();
        v.sync();
        let failed = &v.rows()[0];
        assert_ne!(failed.label, waiting);
        assert!(failed.detail.as_deref().unwrap_or("").contains("502"));
    }

    fn plain(rows: &[String]) -> Vec<String> {
        rows.iter().map(|r| strip_sgr(r)).collect()
    }

    /// Everything on the line is on some row, no row is too wide, and each is in
    /// the color the line was in.
    #[test]
    fn a_long_line_goes_on_under_itself() {
        let long = format!("{GRN}+{}{OFF}", "ab\u{4e2d} ".repeat(20));
        let rows = wrap_styled(&long, 16);
        assert!(rows.len() > 5);
        assert!(rows.iter().all(|r| width(r) <= 16), "{rows:?}");
        assert!(rows.iter().all(|r| r.starts_with(GRN)), "{rows:?}");
        assert!(rows.iter().all(|r| r.ends_with(OFF)), "{rows:?}");
        assert_eq!(plain(&rows).concat(), strip_sgr(&long));
        assert_eq!(wrap_styled("short", 16), ["short"]);
        assert_eq!(wrap_styled("", 16), [""]);
        // An accent stays on its letter.
        let accents = "e\u{301}".repeat(9);
        assert_eq!(wrap_styled(&accents, 8)[1], "e\u{301}");
    }

    /// The jump and the count are of lines, and the cursor is on a row.
    #[test]
    fn files_and_line_numbers_are_found_past_a_wrapped_line() {
        let fetch = Arc::new(Fetcher::new("roest1/dotfiles"));
        let args = vec!["pr".to_string(), "diff".into(), "7".into()];
        let diff = format!(
            "diff --git a/a b/a\n+{}\ndiff --git a/b b/b\n+x",
            "y".repeat(300)
        );
        fetch.seed(Req::Text { args: args.clone() }, Got::Log(Arc::new(diff)));
        let mut v = Viewer::from_cmd("diff", args, Format::Diff, None, fetch.clone());
        fetch.settle();
        v.sync();
        let rows = v.rows();
        assert_eq!(rows.len(), 7);
        assert!(matches!(v.on_action(Action::Key('n'), 0), Flow::Retarget));
        assert_eq!(v.initial_sel(), 5);
        assert!(rows[5].label.contains("b/b"));
        assert!(v.footer().starts_with("line 3 of 4"), "{}", v.footer());
        // Narrower, the same line is further down, and the cursor goes with it.
        assert!(v.wrap_to(40));
        assert_eq!(v.initial_sel(), 9);
        assert!(v.footer().starts_with("line 3 of 4"), "{}", v.footer());
        assert!(matches!(v.on_action(Action::Key('N'), 9), Flow::Retarget));
        assert_eq!(v.initial_sel(), 0);
    }

    /// `--- ` names a file above its hunks and is a removed `-- ` inside one.
    #[test]
    fn a_removed_comment_is_not_a_file_name() {
        let diff =
            "diff --git a/q.sql b/q.sql\n--- a/q.sql\n+++ b/q.sql\n@@ -1 +1 @@\n--- old\n+++ new";
        let rows = format_text(diff, Format::Diff);
        assert!(rows[1].starts_with(BOLD) && rows[2].starts_with(BOLD));
        assert!(rows[4].starts_with(RED), "{:?}", rows[4]);
        assert!(rows[5].starts_with(GRN), "{:?}", rows[5]);
    }

    /// The fetcher remembers the diff from the first time it was opened, and it
    /// was shown again after a push, with nothing to say it was old.
    #[test]
    fn a_diff_opened_again_is_asked_for_again() {
        let fetch = Arc::new(Fetcher::new("a/b"));
        let args = vec!["pr".to_string(), "diff".into(), "7".into()];
        let open = || Viewer::from_cmd("diff", args.clone(), Format::Diff, None, fetch.clone());
        let land = |text: &str| {
            crate::gh::probe::land(|_, _, _| Got::Log(Arc::new(text.to_string())));
        };
        let mut v = open();
        land("+before the push");
        v.tick();
        assert!(v.rows()[0].label.contains("before"));
        let mut v = open();
        assert_eq!(v.rows()[0].label, "asking github\u{2026}");
        // Something else landing is not this landing.
        v.sync();
        assert_eq!(v.rows()[0].label, "asking github\u{2026}");
        land("+after it");
        v.tick();
        assert!(v.rows()[0].label.contains("after"));
    }

    /// `/` found `38` in every colored line, and not a word that a wrap went
    /// through.
    #[test]
    fn a_search_finds_lines_and_not_colors() {
        let fetch = Arc::new(Fetcher::new("a/b"));
        let args = vec!["pr".to_string(), "diff".into()];
        let diff = format!(
            "+short\n+{}needle{}\n-other",
            "x".repeat(76),
            "y".repeat(20)
        );
        let mut v = Viewer::from_cmd("diff", args, Format::Diff, None, fetch);
        crate::gh::probe::land(|_, _, _| Got::Log(Arc::new(diff.clone())));
        v.tick();
        let rows = v.rows();
        assert_eq!(rows.len(), 4);
        assert!(!rows.iter().any(|r| r.label.contains("needle")));
        assert_eq!(tui_core::filter::visible(&rows, "needle"), vec![1, 2]);
        assert_eq!(tui_core::filter::visible(&rows, "yyy"), vec![1, 2]);
        for code in ["38", "0m", "["] {
            assert!(tui_core::filter::visible(&rows, code).is_empty(), "{code}");
        }
    }
}
