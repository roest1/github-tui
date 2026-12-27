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
//!
//! A diff is in two columns where there is room and `delta` to draw them (see
//! `delta`), and in one otherwise and on `s`.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tui_core::{nav::Action, width::width, Flow, FooterItem, Pane, Row, Screen, Split, Tick};

use crate::delta::{self, Why};
use crate::gh::{Fetcher, Got, Maybe, Req};
use crate::keys::{key, note, said};
use crate::paint::{idx, BOLD, DIM, GRN, OFF, ORG, PUR, RED};
use crate::sync;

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

/// The narrowest two columns are drawn in. Each has under 45 cells for the code
/// then, and one column shows more of it.
const WIDE: usize = 100;

/// How often to look whether the two columns are drawn.
const DRAWING: Duration = Duration::from_millis(20);

thread_local! {
    /// `s` was pressed. Kept for the next diff too, until this program ends.
    static ONE_COLUMN: Cell<bool> = const { Cell::new(false) };
}

/// The line of the old file and of the new one that a row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Spot {
    pub old: Option<u32>,
    pub new: Option<u32>,
}

/// A diff, and where things are in it by line.
struct Diff {
    text: Arc<String>,
    files: Vec<usize>,
    spots: Vec<Option<Spot>>,
}

impl Diff {
    fn new(text: Arc<String>) -> Self {
        let (mut files, mut spots) = (Vec::new(), Vec::new());
        let mut at = None;
        for (n, line) in text.lines().enumerate() {
            if line.starts_with("diff --git ") {
                files.push(n);
                at = None;
            } else if line.starts_with("@@ ") {
                at = hunk(line);
                spots.push(None);
                continue;
            }
            spots.push(at.as_mut().and_then(|(old, new)| {
                let (is_old, is_new) = match line.bytes().next() {
                    Some(b'-') => (true, false),
                    Some(b'+') => (false, true),
                    Some(b' ') | None => (true, true),
                    _ => return None,
                };
                let spot = Spot {
                    old: is_old.then_some(*old),
                    new: is_new.then_some(*new),
                };
                *old += u32::from(is_old);
                *new += u32::from(is_new);
                Some(spot)
            }));
        }
        Self { text, files, spots }
    }
}

/// The two first lines of a hunk, off `@@ -14,6 +14,10 @@`.
fn hunk(line: &str) -> Option<(u32, u32)> {
    let mut parts = line.split(' ').skip(1);
    let mut first = |sign| {
        let range = parts.next()?.strip_prefix(sign)?;
        range.split(',').next()?.parse().ok()
    };
    Some((first('-')?, first('+')?))
}

/// The lines as they are drawn, at one width.
#[derive(Default)]
pub(crate) struct Rows {
    /// The width they were wrapped to. `None` before the first time, and after
    /// the lines change.
    cells: Option<usize>,
    /// In two columns.
    two: bool,
    pub text: Vec<String>,
    /// Which line each row is part of.
    pub line: Vec<usize>,
    /// The lines that are more than one row, whole, for `/`. A word the wrap
    /// went through was not found, and a line that was came back in part. In two
    /// columns, every line, with no colors.
    pub whole: HashMap<usize, Arc<str>>,
    /// The rows a file starts at. A diff's only, as are `spots`.
    pub files: Vec<usize>,
    /// What each row shows.
    pub spots: Vec<Option<Spot>>,
}

impl Rows {
    /// Two columns, with no rows yet.
    pub(crate) fn two(cells: usize) -> Self {
        Self {
            cells: Some(cells),
            two: true,
            ..Self::default()
        }
    }

    fn of(lines: &[String], diff: Option<&Diff>, cells: usize) -> Self {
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
        if let Some(diff) = diff {
            rows.files = diff.files.iter().map(|n| rows.first(*n)).collect();
            let spot = |n: &usize| diff.spots.get(*n).copied().flatten();
            rows.spots = rows.line.iter().map(spot).collect();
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

    /// The row of `other` that shows what `row` shows here: the same line of the
    /// same file, or the file's name from above its first one.
    fn same_place(&self, row: usize, other: &Self) -> usize {
        let Some(file) = self.files.partition_point(|f| *f <= row).checked_sub(1) else {
            return 0;
        };
        let range = |rows: &Self| {
            let end = rows.files.get(file + 1).copied();
            let start = rows.files.get(file).or(rows.files.last()).copied();
            start.unwrap_or(0)..end.unwrap_or(rows.spots.len())
        };
        let (here, there) = (range(self), range(other));
        let shows = |r: usize| self.spots.get(r).copied().flatten();
        let above = here.clone().take_while(|r| shows(*r).is_none()).last();
        if above.is_some_and(|r| row <= r) {
            return there.start;
        }
        let near = (row..here.end).chain((here.start..row).rev());
        let Some(spot) = near.filter_map(shows).next() else {
            return there.start;
        };
        let is_it = |r: &usize| {
            other.spots[*r].is_some_and(|s| match spot.new {
                Some(_) => s.new == spot.new,
                None => s.old == spot.old,
            })
        };
        there.clone().find(is_it).unwrap_or(there.start)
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
///
/// Not under test: with no terminal to ask, each time is two `tput`s started,
/// which was most of what `cargo test` took.
fn room() -> usize {
    #[cfg(test)]
    let cells = tests::ROOM.get();
    #[cfg(not(test))]
    let cells = match tui_core::term::Terminal::size() {
        Ok((cols, _)) if cols > 0 => tui_core::app::full_label_cells(cols) as usize,
        _ => 80,
    };
    cells
}

pub struct Viewer {
    title: String,
    url: Option<String>,
    source: Source,
    /// The diff, when that is what this is of and it is here.
    diff: Option<Diff>,
    rows: Rows,
    /// The two columns, while `delta` is drawing them.
    drawing: Option<delta::Drawing>,
    /// Why there are none to be had.
    no_columns: Option<Why>,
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
            diff: None,
            rows: Rows::default(),
            drawing: None,
            no_columns: None,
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
            diff: None,
            rows: Rows::default(),
            drawing: None,
            no_columns: None,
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
            Some(Got::Log(text)) => {
                // Something else landed, and this is drawn already.
                if matches!(state, Maybe::Got(_))
                    && self
                        .diff
                        .as_ref()
                        .is_some_and(|d| Arc::ptr_eq(&d.text, &text))
                {
                    return;
                }
                let lines = format_text(&text, *format);
                self.diff = (*format == Format::Diff).then(|| Diff::new(text));
                Maybe::Got(lines)
            }
            Some(Got::Failed(why)) => Maybe::Cannot(why),
            Some(Got::Denied(d)) => Maybe::Cannot(crate::runs::denied(&d)),
            _ => Maybe::Waiting,
        };
        self.rows.cells = None;
        self.drawing = None;
        if matches!(self.no_columns, Some(Why::Failed(_))) {
            self.no_columns = None;
        }
    }

    /// Is this to be in two columns, `cells` wide?
    fn in_two(&self, cells: usize) -> bool {
        let is_there = self.diff.as_ref().is_some_and(|d| !d.files.is_empty());
        is_there
            && matches!(
                &self.source,
                Source::Fetch {
                    state: Maybe::Got(_),
                    ..
                }
            )
            && cells >= WIDE
            && self.no_columns.is_none()
            && !ONE_COLUMN.get()
    }

    /// Draw the rows for `cells`, unless that is how they are. `None` when they
    /// are the rows they were, and otherwise whether `sel` had to be moved to
    /// stay where it was.
    ///
    /// What was there stays until two columns are drawn, so a window being
    /// dragged wider is not blank for as long as it moves.
    fn lay_out(&mut self, cells: usize) -> Option<bool> {
        if self.in_two(cells) {
            if self.rows.two && self.rows.cells == Some(cells) {
                return None;
            }
            match self.drawing.as_ref().map(delta::Drawing::poll) {
                Some(None) => return None,
                Some(Some(Ok(rows))) if rows.cells == Some(cells) => {
                    self.drawing = None;
                    return Some(self.put(rows));
                }
                Some(Some(Err(why))) => {
                    if let Why::Failed(why) = &why {
                        self.status = format!("no two columns: delta: {why}");
                    }
                    self.no_columns = Some(why);
                }
                // The first time, or the window is another width by now.
                None | Some(Some(Ok(_))) => {
                    let diff = self.diff.as_ref()?;
                    self.drawing = Some(delta::draw(&diff.text, cells));
                    return None;
                }
            }
        }
        self.drawing = None;
        self.wrap_to(cells)
    }

    /// `next` in place of the rows. True when `sel` was moved.
    fn put(&mut self, next: Rows) -> bool {
        let was = self.rows.line.get(self.sel).copied();
        let had = std::mem::replace(&mut self.rows, next);
        let Some(line) = was else {
            return false;
        };
        if had.two != self.rows.two {
            self.sel = had.same_place(self.sel, &self.rows);
        } else if had.line != self.rows.line {
            self.sel = self.rows.first(line);
        } else {
            return false;
        }
        true
    }

    /// One column, wrapped to `cells`. Answers as `lay_out` does.
    fn wrap_to(&mut self, cells: usize) -> Option<bool> {
        if !self.rows.two && self.rows.cells == Some(cells) {
            return None;
        }
        let next = Rows::of(self.lines()?, self.diff.as_ref(), cells);
        Some(self.put(next))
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
        let mut files = self.rows.files.iter().copied();
        let target = if forward {
            files.find(|f| *f > self.sel)
        } else {
            files.take_while(|f| *f < self.sel).last()
        };
        if let Some(row) = target {
            self.sel = row;
        }
        target.is_some()
    }

    /// `s`: one column for two, and back.
    fn switch_columns(&mut self) -> Flow {
        let cells = room();
        let there = if ONE_COLUMN.get() {
            cells >= WIDE
        } else {
            self.in_two(cells)
        };
        if !there {
            self.status = match &self.no_columns {
                Some(Why::Missing) => "two columns are drawn by delta, which is not installed",
                Some(Why::Failed(_)) => "delta could not draw this one: r tries again",
                None if cells < WIDE => "two columns need a wider window",
                None => "",
            }
            .into();
            return Flow::Dirty;
        }
        ONE_COLUMN.set(!ONE_COLUMN.get());
        match self.lay_out(cells) {
            Some(true) => Flow::Retarget,
            _ => Flow::Dirty,
        }
    }
}

/// A line of a diff with nothing in it a terminal would obey.
pub(crate) fn printable(raw: &str) -> String {
    crate::logs::plain(&raw.replace('\t', "    "))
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
        Format::Plain => text.lines().map(printable).collect(),
    }
}

fn format_diff_line(raw: &str, in_hunk: bool) -> String {
    let clean = printable(raw);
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

impl Screen for Viewer {
    /// Nothing for lines that were handed over, such as a finished job's log.
    fn status(&self, cols: u16) -> String {
        match &self.source {
            Source::Static(_) => String::new(),
            Source::Fetch { fetch, req, .. } => sync::age(fetch, std::slice::from_ref(req), cols),
        }
    }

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
        let mut tick = match &mut self.source {
            Source::Static(_) => Tick::Idle,
            Source::Fetch {
                fetch,
                epoch_seen,
                req,
                ..
            } => {
                if fetch.landed(epoch_seen) {
                    self.sync();
                    Tick::Changed
                } else {
                    let shown = std::slice::from_ref(req);
                    sync::aging(fetch, shown, fetch.waiting())
                }
            }
        };
        // The window is another width, so every row is another row. The app has
        // to be told where the cursor's line went.
        let drawing = self.drawing.is_some();
        match self.lay_out(room()) {
            Some(true) => return Tick::Retarget,
            // Nobody else knows that `delta` is done.
            Some(false) if drawing => return Tick::Changed,
            _ => {}
        }
        if self.drawing.is_some() && !matches!(tick, Tick::Changed) {
            tick = Tick::Wake(DRAWING);
        }
        tick
    }

    fn rows(&mut self) -> Vec<Row> {
        // Two columns are `tick`'s, which can say that the cursor moved.
        let cells = room();
        let two = self.in_two(cells);
        if !two {
            self.lay_out(cells);
        }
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
            _ if two && self.rows.cells.is_none() => {
                vec![Row::leaf("drawing it in two columns\u{2026}")]
            }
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
            Action::Key('s') if self.is_diff() => self.switch_columns(),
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
        said(self)
    }
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        if !self.status.is_empty() {
            return Some(vec![note(self.status.clone())]);
        }
        let mut items = Vec::new();
        if let (Some(_), Some(last)) = (self.lines(), self.rows.line.last()) {
            let here = self.rows.line.get(self.sel).map_or(0, |l| l + 1);
            items.push(note(format!("line {here} of {}", last + 1)));
        }
        if self.is_diff() {
            items.push(key("n/N", "next/prev file"));
            if room() >= WIDE && self.no_columns.is_none() {
                let other = if ONE_COLUMN.get() {
                    "two columns"
                } else {
                    "one column"
                };
                items.push(key("s", other));
            }
        }
        if self.url.is_some() {
            items.push(key("o", "browser"));
        }
        if matches!(self.source, Source::Fetch { .. }) {
            items.push(key("r", "refresh"));
        }
        Some(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// How wide the window is.
        pub(super) static ROOM: Cell<usize> = const { Cell::new(80) };
    }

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
        rows.iter().map(|r| crate::paint::unstyled(r)).collect()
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
        assert_eq!(plain(&rows).concat(), crate::paint::unstyled(&long));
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
        assert_eq!(v.wrap_to(40), Some(true));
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

    use crate::delta::tests::{recorded, ASKED, AWKWARD, DRAWS};

    /// The awkward diff, open in a window `cells` wide, with `delta` answering.
    fn wide(cells: usize, draws: Option<Result<String, String>>) -> Viewer {
        ROOM.set(cells);
        ONE_COLUMN.set(false);
        ASKED.set(0);
        DRAWS.set(draws);
        let fetch = Arc::new(Fetcher::new("a/b"));
        let args = vec!["pr".to_string(), "diff".into()];
        let mut v = Viewer::from_cmd("diff", args, Format::Diff, None, fetch);
        crate::gh::probe::land(|_, _, _| Got::Log(Arc::new(AWKWARD.into())));
        v.tick();
        v
    }

    fn says(v: &mut Viewer, row: usize) -> String {
        crate::paint::unstyled(&v.rows()[row].label)
    }

    #[test]
    fn two_columns_are_drawn_where_there_is_room() {
        let mut v = wide(100, Some(Ok(recorded("awkward"))));
        // Asked for, and said to be on its way, not shown in one and redrawn.
        assert!(says(&mut v, 0).starts_with("drawing it in two columns"));
        assert!(matches!(v.tick(), Tick::Changed));
        assert!(v.rows.two);
        // Drawn once, whatever else lands.
        v.sync();
        v.tick();
        assert_eq!(ASKED.get(), 1);

        // `n` and `N` go by file.
        for name in ["run.sh", "renamed: old.rs"] {
            assert!(matches!(v.on_action(Action::Key('n'), 0), Flow::Retarget));
            let at = v.initial_sel();
            assert!(says(&mut v, at).starts_with(name));
        }
        v.on_action(Action::Key('n'), 0);
        assert_eq!(v.footer(), "no next file");
        v.on_action(Action::Key('N'), 0);
        let at = v.initial_sel();
        assert!(says(&mut v, at).starts_with("run.sh"));

        // And `/` finds a word the wrap went through, on either side.
        let rows = v.rows();
        for word in ["Instant) -> Result<(), Error>", "Instant) -> Result<Turned"] {
            assert_eq!(tui_core::filter::visible(&rows, word).len(), 2, "{word}");
        }
    }

    #[test]
    fn s_changes_the_columns_and_stays_on_the_line() {
        let mut v = wide(100, Some(Ok(recorded("awkward"))));
        v.tick();
        assert!(v.footer().contains("s one column"));
        for (two, one) in [
            ("fn off()", "+fn off()"),
            ("fn z()", " fn z()"),
            ("fn turn(", "+fn turn("),
            ("run.sh", "diff --git a/run.sh"),
            ("7: impl Lamp", "diff --git a/old.rs"),
        ] {
            let at = (0..v.rows().len()).find(|r| says(&mut v, *r).contains(two));
            v.focus(at.expect(two));
            assert!(matches!(v.on_action(Action::Key('s'), 0), Flow::Retarget));
            let at = v.initial_sel();
            assert!(
                says(&mut v, at).starts_with(one),
                "{two}: {}",
                says(&mut v, at)
            );
            assert!(v.footer().contains("s two columns"));

            // What was there stays until the two are drawn.
            v.on_action(Action::Key('s'), 0);
            assert!(says(&mut v, at).starts_with(one));
            assert!(matches!(v.tick(), Tick::Retarget));
            let at = v.initial_sel();
            let there = says(&mut v, at);
            let name = if two.starts_with("7:") {
                "renamed:"
            } else {
                two
            };
            assert!(there.contains(name), "{two}: {there}");
        }
        // The next one opens the way this one was left.
        v.on_action(Action::Key('s'), 0);
        let fetch = Arc::new(Fetcher::new("a/b"));
        let mut next = Viewer::from_cmd("diff", vec!["b".into()], Format::Diff, None, fetch);
        crate::gh::probe::land(|_, _, _| Got::Log(Arc::new(AWKWARD.into())));
        next.tick();
        assert!(says(&mut next, 0).starts_with("diff --git"));
    }

    /// A removed line has no place among the new ones.
    #[test]
    fn a_removed_line_is_found_by_its_old_number() {
        let mut v = wide(100, Some(Ok(recorded("awkward"))));
        v.on_action(Action::Key('s'), 0);
        let at = (0..v.rows().len()).find(|r| says(&mut v, *r).starts_with("-fn turn"));
        v.focus(at.unwrap());
        v.on_action(Action::Key('s'), 0);
        v.tick();
        let at = v.initial_sel();
        assert!(says(&mut v, at).contains("fn turn("));
    }

    #[test]
    fn one_column_is_there_whenever_two_are_not() {
        // No room.
        let mut v = wide(WIDE - 1, Some(Ok(recorded("awkward"))));
        assert!(says(&mut v, 0).starts_with("diff --git"));
        assert!(!v.footer().contains("column"));
        v.on_action(Action::Key('s'), 0);
        assert!(v.footer().contains("wider window"));
        assert_eq!(ASKED.get(), 0);
        // The window is made wider, and narrower again.
        ROOM.set(100);
        v.tick();
        v.tick();
        assert!(v.rows.two);
        ROOM.set(60);
        v.tick();
        assert!(!v.rows.two && says(&mut v, 0).starts_with("diff --git"));

        // Not installed: nothing is said until it is asked for.
        let mut v = wide(100, None);
        v.tick();
        assert!(says(&mut v, 0).starts_with("diff --git"));
        assert!(!v.footer().contains("column"), "{}", v.footer());
        v.on_action(Action::Key('s'), 0);
        assert!(v.footer().contains("not installed"));
        v.tick();
        assert_eq!(ASKED.get(), 1);

        // Pressed before the diff is there, it is not kept for later.
        let mut v = wide(100, Some(Ok(recorded("awkward"))));
        v.on_action(Action::Key('r'), 0);
        v.on_action(Action::Key('s'), 0);
        assert!(!ONE_COLUMN.get());

        // It failed, which is said.
        let mut v = wide(100, Some(Err("out of memory".into())));
        v.tick();
        assert!(says(&mut v, 0).starts_with("diff --git"));
        assert!(v.footer().contains("out of memory"), "{}", v.footer());
    }
}
