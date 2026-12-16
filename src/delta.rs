//! A diff in two columns, the old beside the new, drawn by `delta`.
//!
//! The viewer keeps its own rows, keys and search, so what this does is run
//! `delta` on a thread and read back what each row of its picture IS: which
//! file it is in, which line of the old and of the new it shows, and which rows
//! are one line going on. The picture itself does not say. A file's heading is
//! a name on a line, and a wrapped line is a row with no number. So it is asked
//! to put a mark at each place (`mark`), and the marks are taken out again.
//!
//! The user's own `[delta]` settings are read, as for `git diff`, so it is in
//! the colors they chose. The options here are the ones that would move a mark.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use crate::viewer::{Rows, Spot};

/// What `delta` is told to draw where something has to be found again. Private
/// characters, and from the last plane: the first one's are in icon fonts.
mod mark {
    pub const FILE: char = '\u{10f000}';
    pub const OLD: char = '\u{10f001}';
    pub const NEW: char = '\u{10f002}';
    pub const WRAP: char = '\u{10f003}';
    pub const WRAP_RIGHT: char = '\u{10f004}';
    pub const RIGHT: char = '\u{10f005}';
    pub const ALL: std::ops::RangeInclusive<char> = FILE..=RIGHT;
}

/// The longest line it is handed. It compares two lines letter by letter, in
/// memory that grows with the square of them: one line of 500 KB asked for 3 TB,
/// and `--max-line-length` is not looked at when lines are wrapped.
const LONGEST: usize = 2000;

/// How long it may take. The largest diff GitHub sends is under two seconds.
const LIMIT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Why {
    /// It is not installed.
    Missing,
    Failed(String),
}

/// One picture, on its way.
pub(crate) struct Drawing(mpsc::Receiver<Result<Rows, Why>>);

impl Drawing {
    /// `None` until it is there.
    pub(crate) fn poll(&self) -> Option<Result<Rows, Why>> {
        match self.0.try_recv() {
            Ok(drawn) => Some(drawn),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(Why::Failed("it stopped halfway".into())))
            }
        }
    }
}

/// Draw `diff`, `cells` wide.
pub(crate) fn draw(diff: &Arc<String>, cells: usize) -> Drawing {
    let (tx, rx) = mpsc::channel();
    // No test starts one: what it draws depends on its version.
    #[cfg(test)]
    let _ = tx.send(tests::drawn(diff, cells));
    #[cfg(not(test))]
    {
        let diff = Arc::clone(diff);
        std::thread::spawn(move || {
            let _ = tx.send(run(&given(&diff), cells).and_then(|out| read(&out, cells)));
        });
    }
    Drawing(rx)
}

/// The diff as it is handed over: nothing in it that a terminal would obey, no
/// mark that is not ours, and no line longer than `LONGEST`.
fn given(diff: &str) -> String {
    let mut out = String::with_capacity(diff.len());
    for raw in diff.lines() {
        let line = crate::viewer::printable(raw);
        let long = line.chars().count().saturating_sub(LONGEST);
        let keep = if long > 0 { LONGEST } else { usize::MAX };
        out.extend(line.chars().take(keep).map(|c| {
            if mark::ALL.contains(&c) {
                '\u{fffd}'
            } else {
                c
            }
        }));
        if long > 0 {
            out.push_str(&format!(" \u{2026} {long} more, in one column"));
        }
        out.push('\n');
    }
    out
}

fn args(cells: usize, light: bool) -> Vec<String> {
    use mark::{FILE, NEW, OLD, RIGHT, WRAP, WRAP_RIGHT};
    let mut args: Vec<String> = [
        "--side-by-side",
        "--line-numbers",
        "--hyperlinks=false",
        // It would ask the terminal, which is this program's.
        "--detect-dark-light=never",
        if light { "--light" } else { "--dark" },
    ]
    .map(String::from)
    .into();
    for (name, value) in [
        ("paging", "never".to_string()),
        ("width", cells.to_string()),
        // It leaves out what does not fit in two rows, which in a diff is the
        // half that changed.
        ("wrap-max-lines", "unlimited".into()),
        ("file-style", "bold 215".into()),
        // Its own is the color of the band behind the row under the cursor, and
        // the number went. A gray by its index is made brighter there.
        ("line-numbers-zero-style", "240".into()),
        ("file-modified-label", FILE.into()),
        ("file-added-label", format!("{FILE}added:")),
        ("file-removed-label", format!("{FILE}removed:")),
        ("file-renamed-label", format!("{FILE}renamed:")),
        ("file-copied-label", format!("{FILE}copied:")),
        (
            "line-numbers-left-format",
            format!("{OLD}{{nm:^4}}\u{2502}"),
        ),
        (
            "line-numbers-right-format",
            format!("{NEW}{{np:^4}}\u{2502}"),
        ),
        ("wrap-left-symbol", WRAP.into()),
        ("wrap-right-symbol", WRAP_RIGHT.into()),
        ("wrap-right-prefix-symbol", RIGHT.into()),
    ] {
        args.extend([format!("--{name}"), value]);
    }
    args
}

fn run(diff: &str, cells: usize) -> Result<String, Why> {
    let [r, g, b] = tui_core::term_info().bg.map(u32::from);
    let light = r * 299 + g * 587 + b * 114 > 127_500;
    let mut child = Command::new("delta")
        .args(args(cells, light))
        // It reads the settings of the repository it is in, which is whichever
        // one this program was started from.
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Why::Missing,
            _ => Why::Failed(e.to_string()),
        })?;
    // Each pipe on a thread of its own, so none can fill while another is
    // waited on.
    let (tx, rx) = mpsc::channel();
    let mut pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    std::thread::scope(|s| {
        s.spawn(move || {
            if let Some(mut to) = pipes.0.take() {
                let _ = to.write_all(diff.as_bytes());
            }
        });
        let err = s.spawn(move || {
            let mut said = Vec::new();
            if let Some(from) = pipes.2.take() {
                let _ = from.take(4096).read_to_end(&mut said);
            }
            said
        });
        s.spawn(move || {
            let mut out = Vec::new();
            if let Some(mut from) = pipes.1.take() {
                let _ = from.read_to_end(&mut out);
            }
            let _ = tx.send(out);
        });
        let out = rx.recv_timeout(LIMIT);
        if out.is_err() {
            let _ = child.kill();
        }
        let ended = child.wait();
        let said = err.join().unwrap_or_default();
        match (out, ended) {
            (Err(_), _) => Err(Why::Failed(format!(
                "it was stopped after {} seconds",
                LIMIT.as_secs()
            ))),
            (Ok(out), Ok(status)) if status.success() => {
                Ok(String::from_utf8_lossy(&out).into_owned())
            }
            _ => {
                let said = String::from_utf8_lossy(&said);
                let first = said.lines().find(|l| !l.trim().is_empty());
                Err(Why::Failed(crate::logs::plain(
                    first.unwrap_or("it failed and did not say why"),
                )))
            }
        }
    })
}

/// One side of a row: the number, if it has one, and the text.
fn side(s: &str) -> (Option<u32>, &str) {
    let (number, text) = s.split_once('\u{2502}').unwrap_or((s, ""));
    (number.trim().parse().ok(), text)
}

/// A side of a wrapped line without what says it is wrapped.
fn piece(s: &str) -> &str {
    let s = s.rsplit_once(mark::RIGHT).map_or(s, |(_, s)| s);
    let end = s.trim_end();
    end.strip_suffix([mark::WRAP, mark::WRAP_RIGHT])
        .unwrap_or(end)
}

/// What it drew, as rows.
fn read(out: &str, cells: usize) -> Result<Rows, Why> {
    let mut rows = Rows::two(cells);
    // Both sides of the line the last row is part of, for `/`.
    let mut sides = (String::new(), String::new());
    for raw in out.lines() {
        let raw = crate::logs::clean(raw);
        let reads = tui_core::width::unstyled(&raw);
        // It starts with an empty row, which is where the cursor would be.
        if reads.is_empty() && rows.text.is_empty() {
            continue;
        }
        let mut spot = None;
        let mut goes_on = false;
        if reads.starts_with(mark::FILE) {
            rows.files.push(rows.text.len());
        } else if let Some((old, new)) = reads
            .strip_prefix(mark::OLD)
            .and_then(|r| r.split_once(mark::NEW))
        {
            let ((old, left), (new, right)) = (side(old), side(new));
            goes_on = old.is_none() && new.is_none() && !rows.text.is_empty();
            if !goes_on {
                sides = Default::default();
                spot = Some(Spot { old, new });
            }
            sides.0.push_str(piece(left));
            sides.1.push_str(piece(right));
        }
        let line = match rows.line.last() {
            Some(last) if goes_on => *last,
            Some(last) => last + 1,
            None => 0,
        };
        // Every line and not only the wrapped ones: a row here is mostly colors,
        // and to take them out again for each letter typed was seven times the
        // work. And a line's number is not something it says.
        let whole = if goes_on || spot.is_some() {
            format!("{} {}", sides.0, sides.1)
        } else {
            shown(&reads)
        };
        rows.whole.insert(line, whole.into());
        rows.text.push(shown(&raw));
        rows.line.push(line);
        rows.spots.push(spot);
    }
    if rows.files.is_empty() {
        return Err(Why::Failed("it drew no file that could be found".into()));
    }
    Ok(rows)
}

/// A row with what belongs where the marks are.
fn shown(row: &str) -> String {
    let row = row.replacen(&format!("{} ", mark::FILE), "", 1);
    let mut out = String::with_capacity(row.len());
    for c in row.chars() {
        match c {
            mark::FILE => {}
            mark::OLD | mark::NEW => out.push('\u{2502}'),
            mark::WRAP => out.push('\u{21b5}'),
            mark::WRAP_RIGHT => out.push('\u{21b4}'),
            mark::RIGHT => out.push('\u{2026}'),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;

    thread_local! {
        /// What `draw` answers, and how often it was asked. Nothing: not
        /// installed.
        pub(crate) static DRAWS: RefCell<Option<Result<String, String>>> =
            const { RefCell::new(None) };
        pub(crate) static ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub(super) fn drawn(_: &str, cells: usize) -> Result<Rows, Why> {
        ASKED.set(ASKED.get() + 1);
        match DRAWS.with_borrow(Clone::clone) {
            None => Err(Why::Missing),
            Some(Err(why)) => Err(Why::Failed(why)),
            Some(Ok(out)) => read(&out, cells),
        }
    }

    /// What is awkward about a diff: a binary file, one moved, one only made
    /// executable, a line too long for its side, and one that is a word longer.
    pub(crate) const AWKWARD: &str = "\
diff --git a/lamp.png b/lamp.png
index 1111111..2222222 100644
Binary files a/lamp.png and b/lamp.png differ
diff --git a/run.sh b/run.sh
old mode 100644
new mode 100755
diff --git a/old.rs b/new.rs
similarity index 90%
rename from old.rs
rename to new.rs
index 1111111..2222222 100644
--- a/old.rs
+++ b/new.rs
@@ -7,3 +7,4 @@ impl Lamp {
 fn a() {}
-fn turn(speed: u32, direction: Direction, until: Instant) -> Result<(), Error> {}
+fn turn(speed: u32, direction: Direction, until: Instant) -> Result<Turned, Error> {}
+fn off() {}
 fn z() {}
\\ No newline at end of file
";

    fn recordings() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("shots/delta")
    }

    /// What the real one drew.
    pub(crate) fn recorded(name: &str) -> String {
        std::fs::read_to_string(recordings().join(name)).expect("a recording")
    }

    /// Not a check: it writes what `shots/bin/delta` and these tests play back.
    #[test]
    #[ignore = "it needs delta, and rewrites shots/delta"]
    fn record_what_delta_draws() {
        // No settings but the ones every machine has.
        std::env::set_var("HOME", "/nonexistent");
        std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
        std::env::set_var("COLORTERM", "truecolor");
        let gh = recordings().with_file_name("bin/gh");
        let diff = Command::new(gh)
            .args(["pr", "diff", "213", "--repo", "sam-dev/lighthouse"])
            .output()
            .expect("the stand-in runs");
        let diff = String::from_utf8(diff.stdout).expect("text");
        for (name, diff, cells) in [("135", diff.as_str(), 135), ("awkward", AWKWARD, 100)] {
            let out = run(&given(diff), cells).expect("delta draws it");
            assert!(read(&out, cells).is_ok());
            std::fs::write(recordings().join(name), out).expect("written");
        }
    }

    #[test]
    fn every_file_and_line_is_found_in_the_picture() {
        let rows = read(&recorded("awkward"), 100).unwrap();
        let says = |r: usize| tui_core::width::unstyled(&rows.text[r]).into_owned();
        let files: Vec<String> = rows.files.iter().map(|f| says(*f)).collect();
        assert_eq!(files.len(), 3, "{files:?}");
        assert_eq!(files[0], "lamp.png (binary file)");
        assert!(files[1].starts_with("run.sh"), "{files:?}");
        assert!(files[2].starts_with("renamed: old.rs"), "{files:?}");

        let row = |old, new| {
            let spot = Some(Spot { old, new });
            rows.spots
                .iter()
                .position(|s| *s == spot)
                .expect("the line")
        };
        assert!(says(row(Some(7), Some(7))).contains("fn a()"));
        assert!(says(row(None, Some(9))).contains("fn off()"));
        assert!(says(row(Some(9), Some(10))).contains("fn z()"));

        // The wrapped one is one line, with both its sides whole.
        let turn = row(Some(8), Some(8));
        assert_eq!(rows.line[turn], rows.line[turn + 1]);
        assert_eq!(rows.spots[turn + 1], None);
        assert!(rows.text[row(Some(7), Some(7))].contains("\x1b[38;5;240m  7"));
        let whole = &rows.whole[&rows.line[turn]];
        for side in ["Result<(), Error> {}", "Result<Turned, Error> {}"] {
            assert!(
                whole.contains(&format!("until: Instant) -> {side}")),
                "{whole}"
            );
        }
        // What a line says is not its number, nor the rule between the sides.
        let off = &rows.whole[&rows.line[row(None, Some(9))]];
        assert_eq!(&**off, " fn off() {}");

        assert!(!rows.text.concat().contains(|c| mark::ALL.contains(&c)));
        for row in &rows.text {
            assert!(tui_core::width::width(row) <= 100, "{row}");
        }
    }

    /// A line of 500 KB made it ask for 3 TB, and a pull request may hold our
    /// marks or a terminal's escapes.
    #[test]
    fn what_it_is_handed_is_short_and_harmless() {
        let long = format!("+{}", "x".repeat(LONGEST + 9));
        let diff = given(&format!("{long}\n+\u{10f000}\x1b]0;title\x07a\tb\r\n"));
        let lines: Vec<&str> = diff.lines().collect();
        assert_eq!(lines[0].matches('x').count(), LONGEST - 1);
        assert!(
            lines[0].ends_with(" 10 more, in one column"),
            "{}",
            lines[0]
        );
        assert_eq!(lines[1], "+\u{fffd}a    b");
    }

    /// Settings of the user's can leave no mark to find anything by.
    #[test]
    fn a_picture_with_no_file_in_it_is_refused() {
        assert!(matches!(read("-a\n+b\n", 100), Err(Why::Failed(_))));
        assert!(matches!(read("", 100), Err(Why::Failed(_))));
    }
}
