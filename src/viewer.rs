//! Full-width scrollable in-TUI viewer for PR diffs, changed files, full CI
//! logs, and READMEs.
//!
//! Replaces `Flow::Detach` (`gh pr diff`, `less -R`, external `nvim`) so
//! reading diffs, logs, and docs stays inside `github-tui` with native
//! `j`/`k`/`gg`/`G`/`ctrl-d`/`ctrl-u` motion and `/` live filtering.

use std::sync::Arc;

use tui_core::{nav::Action, Flow, Pane, Row, Screen, Split, Tick};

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

pub struct Viewer {
    title: String,
    url: Option<String>,
    source: Source,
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
        fetch.request(req.clone());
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
            Some(Got::Log(text)) => Maybe::Got(format_text(&text, *format)),
            Some(Got::Failed(why)) => Maybe::Cannot(why),
            Some(Got::Denied(d)) => Maybe::Cannot(crate::runs::denied(&d)),
            _ => Maybe::Waiting,
        };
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
        let target = if forward {
            lines
                .iter()
                .enumerate()
                .skip(self.sel + 1)
                .find(|(_, l)| is_header(l))
                .map(|(i, _)| i)
        } else {
            lines
                .iter()
                .enumerate()
                .take(self.sel)
                .rev()
                .find(|(_, l)| is_header(l))
                .map(|(i, _)| i)
        };
        if let Some(i) = target {
            self.sel = i;
            true
        } else {
            false
        }
    }
}

fn format_text(text: &str, format: Format) -> Vec<String> {
    match format {
        Format::Diff => text.lines().map(format_diff_line).collect(),
        Format::Plain => text
            .lines()
            .map(|l| crate::logs::plain(&l.replace('\t', "    ")))
            .collect(),
    }
}

fn format_diff_line(raw: &str) -> String {
    let clean = crate::logs::plain(&raw.replace('\t', "    "));
    if clean.starts_with("diff --git ") {
        format!("{BOLD}{ORG}{clean}{OFF}")
    } else if clean.starts_with("+++ ") || clean.starts_with("--- ") {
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
        let Source::Fetch {
            fetch, epoch_seen, ..
        } = &mut self.source
        else {
            return Tick::Idle;
        };
        if fetch.landed(epoch_seen) {
            self.sync();
            return Tick::Changed;
        }
        fetch.waiting()
    }

    fn rows(&mut self) -> Vec<Row> {
        match &self.source {
            Source::Static(lines) => {
                if lines.is_empty() {
                    vec![Row::leaf("nothing to show")]
                } else {
                    lines.iter().map(Row::leaf).collect()
                }
            }
            Source::Fetch { state, .. } => match state {
                Maybe::Waiting => vec![Row::leaf("asking github\u{2026}")],
                Maybe::Cannot(why) => vec![Row::leaf("could not load")
                    .detail(why.clone())
                    .badged("!", idx::RED)],
                Maybe::Got(lines) if lines.is_empty() => vec![Row::leaf("nothing to show")],
                Maybe::Got(lines) => lines.iter().map(Row::leaf).collect(),
            },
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
                parts.push(format!("line {} of {}", self.sel + 1, lines.len()));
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
        v.sync();
        let failed = &v.rows()[0];
        assert_ne!(failed.label, waiting);
        assert!(failed.detail.as_deref().unwrap_or("").contains("502"));
    }
}
