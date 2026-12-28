//! Markdown as pane lines: a README you can read beside the list.
//!
//! Not a full rendering. A pane is a column of text in one size, so headings
//! are bold, a picture is its alt text, and a table keeps its columns. What
//! draws headings at size and pictures as pictures is the reader `v` opens
//! (`about::reader`).
//!
//! The source is somebody else's text, so every control character is dropped
//! before it is parsed (`logs::plain`), and the only escapes in what comes out
//! are the ones written here.
//!
//! HTML is stripped rather than shown: half the READMEs on GitHub open with a
//! centred `<div>` holding a logo and a row of badges, and the tags are noise
//! around the words. Badges are dropped whole, since a badge with no picture
//! is a word like "build" that says nothing.

use pulldown_cmark::{BlockQuoteKind, Event, Options, Parser, Tag, TagEnd};
use tui_core::width::{char_width, pad, width};

use crate::paint::{BLU, BOLD, DIM, GRN, GRY, OFF, ORG, PUR, RED, YEL};

const ITALIC: &str = "\x1b[3m";
const STRUCK: &str = "\x1b[9m";

/// A run of text in one style. The style is the escapes that start it.
type Span = (String, String);

/// `src` as lines of at most `cells`, styled, except that a line of code is
/// left as long as it is: wrapped code is a different command.
pub fn lines(src: &str, cells: usize) -> Vec<String> {
    let clean: Vec<String> = src
        .lines()
        .map(|l| crate::logs::plain(&l.replace('\t', "    ")))
        .collect();
    let clean = clean.join("\n");
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM;
    let mut out = Out {
        cells: cells.max(12),
        ..Out::default()
    };
    for event in Parser::new_ext(&clean, opts) {
        out.event(event);
    }
    out.flush();
    out.lines
}

#[derive(Default)]
struct Out {
    cells: usize,
    lines: Vec<String>,
    /// A blank line is owed before the next line, if there is one. Owed and
    /// not written, so a block that turns out to be empty (a row of badges)
    /// leaves no hole.
    gap: bool,
    /// What each enclosing list item and quote puts before a line: on its
    /// first line, then on the rest.
    indent: Vec<(String, String)>,
    styles: Vec<&'static str>,
    spans: Vec<Span>,
    /// The number of the next item, for each open list. `None` is bullets.
    lists: Vec<Option<u64>>,
    code: Option<String>,
    html: Option<String>,
    /// The picture being read: whether it is a badge, and its alt text.
    picture: Option<(bool, String)>,
    table: Option<Vec<Vec<Vec<Span>>>>,
}

impl Out {
    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => {
                if let Some((_, alt)) = &mut self.picture {
                    alt.push_str(&t);
                } else if let Some(code) = &mut self.code {
                    code.push_str(&t);
                } else {
                    self.say(&t);
                }
            }
            Event::Code(t) => {
                if let Some((_, alt)) = &mut self.picture {
                    alt.push_str(&t);
                } else {
                    let style = format!("{}{GRN}", self.style());
                    self.spans.push((style, t.into_string()));
                }
            }
            Event::Html(t) => match &mut self.html {
                Some(html) => html.push_str(&t),
                None => self.markup(&t),
            },
            Event::InlineHtml(t) => self.markup(&t),
            Event::SoftBreak => self.say(" "),
            Event::HardBreak => self.say("\n"),
            Event::Rule => {
                self.flush();
                self.gap = true;
                let n = self.room().min(72);
                self.line(format!("{DIM}{}{OFF}", "\u{2500}".repeat(n)));
                self.gap = true;
            }
            Event::TaskListMarker(done) => {
                let (style, mark) = if done {
                    (GRN, "\u{2611} ")
                } else {
                    (GRY, "\u{2610} ")
                };
                self.spans.push((style.into(), mark.into()));
            }
            // Math and footnotes are not switched on.
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => self.flush(),
            Tag::Heading { .. } => {
                self.flush();
                self.gap = true;
                self.styles.push(BOLD);
            }
            Tag::BlockQuote(kind) => {
                self.flush();
                self.owe();
                let (colour, name) = match kind {
                    Some(BlockQuoteKind::Note) => (BLU, "Note"),
                    Some(BlockQuoteKind::Tip) => (GRN, "Tip"),
                    Some(BlockQuoteKind::Important) => (PUR, "Important"),
                    Some(BlockQuoteKind::Warning) => (YEL, "Warning"),
                    Some(BlockQuoteKind::Caution) => (RED, "Caution"),
                    None => (DIM, ""),
                };
                let bar = format!("{colour}\u{2503}{OFF} ");
                self.indent.push((bar.clone(), bar));
                if !name.is_empty() {
                    self.line(format!("{BOLD}{colour}{name}{OFF}"));
                }
            }
            Tag::CodeBlock(_) => {
                self.flush();
                self.code = Some(String::new());
            }
            Tag::HtmlBlock => {
                self.flush();
                self.html = Some(String::new());
            }
            Tag::List(first) => {
                self.flush();
                if self.lists.is_empty() {
                    self.owe();
                } else {
                    self.gap = false;
                }
                self.lists.push(first);
            }
            Tag::Item => {
                let nested = self.lists.len() > 1;
                let mark = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        *n += 1;
                        format!("{}. ", *n - 1)
                    }
                    _ if nested => "\u{25e6} ".into(),
                    _ => "\u{2022} ".into(),
                };
                let rest = " ".repeat(width(&mark));
                self.indent.push((format!("{ORG}{mark}{OFF}"), rest));
            }
            Tag::Emphasis => self.styles.push(ITALIC),
            Tag::Strong => self.styles.push(BOLD),
            Tag::Strikethrough => self.styles.push(STRUCK),
            Tag::Link { .. } => self.styles.push(BLU),
            Tag::Image { dest_url, .. } => {
                self.picture = Some((is_badge(&dest_url), String::new()))
            }
            Tag::Table(_) => {
                self.flush();
                self.table = Some(Vec::new());
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(rows) = &mut self.table {
                    rows.push(Vec::new());
                }
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                self.flush();
                self.gap = true;
            }
            TagEnd::Heading(_) => {
                self.flush();
                self.styles.pop();
                self.gap = true;
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.indent.pop();
                self.gap = true;
            }
            TagEnd::CodeBlock => {
                for l in self.code.take().unwrap_or_default().lines() {
                    self.line(format!("{DIM}\u{2503}{OFF} {GRN}{l}{OFF}"));
                }
                self.gap = true;
            }
            TagEnd::HtmlBlock => {
                let html = self.html.take().unwrap_or_default();
                self.markup(&html);
                self.flush();
                self.gap = true;
            }
            TagEnd::List(_) => {
                self.lists.pop();
                self.gap = self.lists.is_empty();
            }
            TagEnd::Item => {
                self.flush();
                self.indent.pop();
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link => {
                self.styles.pop();
            }
            TagEnd::Image => {
                if let Some((false, alt)) = self.picture.take() {
                    self.picture_of(&alt);
                }
            }
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.spans);
                if let Some(row) = self.table.as_mut().and_then(|t| t.last_mut()) {
                    row.push(cell);
                }
            }
            TagEnd::Table => {
                let rows = self.table.take().unwrap_or_default();
                for l in table(&rows, self.room()) {
                    self.line(l);
                }
                self.gap = true;
            }
            _ => {}
        }
    }

    fn style(&self) -> String {
        self.styles.concat()
    }

    fn say(&mut self, text: &str) {
        self.spans.push((self.style(), text.to_string()));
    }

    fn picture_of(&mut self, alt: &str) {
        let alt = alt.trim();
        if !alt.is_empty() {
            self.spans.push((GRY.into(), format!("[picture: {alt}]")));
        }
    }

    /// The words in a piece of HTML. Tags go; the few that mean a new line or
    /// a heading are read as that.
    fn markup(&mut self, html: &str) {
        let mut rest = html;
        while let Some(at) = rest.find('<') {
            self.words(&rest[..at]);
            rest = &rest[at..];
            if let Some(comment) = rest.strip_prefix("<!--") {
                rest = comment.split_once("-->").map_or("", |(_, r)| r);
                continue;
            }
            let Some(close) = rest.find('>') else {
                return;
            };
            let tag = &rest[1..close];
            rest = &rest[close + 1..];
            let name: String = tag
                .trim_start_matches('/')
                .chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect::<String>()
                .to_ascii_lowercase();
            let closing = tag.starts_with('/');
            match name.as_str() {
                // What is inside these is not for reading.
                "style" | "script" if !closing => {
                    let end = format!("</{name}");
                    rest = rest.find(&end).map_or("", |i| &rest[i..]);
                }
                "img" if !is_badge(attr(tag, "src")) => {
                    let alt = attr(tag, "alt").to_string();
                    self.picture_of(&alt);
                }
                "br" => self.say("\n"),
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "summary" => {
                    if closing {
                        if self.styles.last() == Some(&BOLD) {
                            self.styles.pop();
                        }
                    } else {
                        self.styles.push(BOLD);
                    }
                    self.say("\n");
                }
                "p" | "div" | "li" | "tr" | "ul" | "ol" | "table" => self.say("\n"),
                _ => {}
            }
        }
        self.words(rest);
    }

    fn words(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let text = text
            .replace('\n', " ")
            .replace("&nbsp;", " ")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&amp;", "&");
        self.say(&text);
    }

    /// The cells left for text inside every quote and list around it.
    fn room(&self) -> usize {
        let taken: usize = self.indent.iter().map(|(_, rest)| width(rest)).sum();
        self.cells.saturating_sub(taken).max(8)
    }

    /// Write the paragraph gathered so far, if it has any words.
    fn flush(&mut self) {
        let spans = std::mem::take(&mut self.spans);
        if self.table.is_some() {
            return;
        }
        for l in wrap(&spans, self.room()) {
            self.line(l);
        }
    }

    /// Write the blank line now, before an indent it does not belong to opens.
    fn owe(&mut self) {
        if std::mem::take(&mut self.gap) && !self.lines.is_empty() {
            let indent: String = self.indent.iter().map(|(_, rest)| rest.as_str()).collect();
            self.lines.push(indent.trim_end().to_string());
        }
    }

    fn line(&mut self, text: String) {
        self.owe();
        let mut l = String::new();
        for (first, rest) in &mut self.indent {
            l.push_str(first);
            first.clone_from(rest);
        }
        l.push_str(&text);
        self.lines.push(l);
    }
}

/// A status picture rather than one of the project.
fn is_badge(url: &str) -> bool {
    let url = url.to_ascii_lowercase();
    ["shields.io", "badge", "/workflows/", "/actions/"]
        .iter()
        .any(|s| url.contains(s))
}

/// The value of one attribute in a tag's text, or nothing.
pub(crate) fn attr<'a>(tag: &'a str, name: &str) -> &'a str {
    for quote in ['"', '\''] {
        if let Some((_, v)) = tag.split_once(&format!(" {name}={quote}")) {
            return v.split(quote).next().unwrap_or_default();
        }
    }
    ""
}

/// `spans` broken at spaces into lines of at most `cells`, each ending with
/// its styles off. A word is never parted from itself by a change of style,
/// and one wider than the line is cut where the line ends: text without
/// spaces, such as Japanese, is all one word.
fn wrap(spans: &[Span], cells: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let (mut line, mut used) = (String::new(), 0);
    let mut word: Vec<(char, &str)> = Vec::new();
    let mut space = false;

    fn put<'a>(
        word: &mut Vec<(char, &'a str)>,
        space: &mut bool,
        line: &mut String,
        used: &mut usize,
        lines: &mut Vec<String>,
        cells: usize,
    ) {
        if word.is_empty() {
            return;
        }
        let wide: usize = word.iter().map(|(c, _)| char_width(*c)).sum();
        if *used > 0 && *used + usize::from(*space) + wide > cells {
            lines.push(std::mem::take(line));
            *used = 0;
        } else if *space && *used > 0 {
            line.push(' ');
            *used += 1;
        }
        *space = false;
        let mut on: &'a str = "";
        for (c, style) in word.drain(..) {
            let w = char_width(c);
            if *used + w > cells {
                if !on.is_empty() {
                    line.push_str(OFF);
                }
                lines.push(std::mem::take(line));
                *used = 0;
                on = "";
            }
            if style != on {
                if !on.is_empty() {
                    line.push_str(OFF);
                }
                line.push_str(style);
                on = style;
            }
            line.push(c);
            *used += w;
        }
        if !on.is_empty() {
            line.push_str(OFF);
        }
    }

    for (style, text) in spans {
        for c in text.chars() {
            match c {
                '\n' => {
                    put(
                        &mut word, &mut space, &mut line, &mut used, &mut lines, cells,
                    );
                    if used > 0 {
                        lines.push(std::mem::take(&mut line));
                        used = 0;
                    }
                }
                c if c.is_whitespace() => {
                    put(
                        &mut word, &mut space, &mut line, &mut used, &mut lines, cells,
                    );
                    space = true;
                }
                c => word.push((c, style)),
            }
        }
    }
    put(
        &mut word, &mut space, &mut line, &mut used, &mut lines, cells,
    );
    if used > 0 {
        lines.push(line);
    }
    lines
}

/// The narrowest a column is squeezed to. Under this its words are in pieces.
const COLUMN: usize = 9;

/// A table in columns, its first row bold over a rule. The widest column
/// gives way until the table fits, and its cells wrap. One with too many
/// columns for that is a list: each row as its headings and what they say.
fn table(rows: &[Vec<Vec<Span>>], cells: usize) -> Vec<String> {
    let n = rows.iter().map(Vec::len).max().unwrap_or(0);
    if n == 0 {
        return Vec::new();
    }
    let natural = |cell: &Vec<Span>| cell.iter().map(|(_, t)| width(t)).sum::<usize>();
    let mut cols: Vec<usize> = (0..n)
        .map(|c| {
            let widest = rows.iter().filter_map(|r| r.get(c)).map(natural).max();
            widest.unwrap_or(0).max(1)
        })
        .collect();
    let between = 3 * (n - 1);
    while cols.iter().sum::<usize>() + between > cells {
        let Some(big) = (0..n)
            .max_by_key(|&c| cols[c])
            .filter(|&c| cols[c] > COLUMN)
        else {
            return stacked(rows, cells);
        };
        cols[big] -= 1;
    }
    let mut out = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let wrapped: Vec<Vec<String>> = (0..n)
            .map(|c| {
                let mut cell = row.get(c).cloned().unwrap_or_default();
                if i == 0 {
                    for (style, _) in &mut cell {
                        style.insert_str(0, BOLD);
                    }
                }
                wrap(&cell, cols[c])
            })
            .collect();
        for l in 0..wrapped.iter().map(Vec::len).max().unwrap_or(0) {
            let parts: Vec<String> = (0..n)
                .map(|c| pad(wrapped[c].get(l).map_or("", String::as_str), cols[c]))
                .collect();
            out.push(
                parts
                    .join(&format!(" {DIM}\u{2502}{OFF} "))
                    .trim_end()
                    .into(),
            );
        }
        if i == 0 {
            let rules: Vec<String> = cols.iter().map(|&w| "\u{2500}".repeat(w)).collect();
            out.push(format!(
                "{DIM}{}{OFF}",
                rules.join("\u{2500}\u{253c}\u{2500}")
            ));
        }
    }
    out
}

/// A table as `heading: value` lines, a blank line between its rows.
fn stacked(rows: &[Vec<Vec<Span>>], cells: usize) -> Vec<String> {
    let Some((heads, body)) = rows.split_first() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for row in body {
        if !out.is_empty() {
            out.push(String::new());
        }
        for (c, cell) in row.iter().enumerate().filter(|(_, cell)| !cell.is_empty()) {
            let mut line: Vec<Span> = match heads.get(c) {
                Some(head) if !head.is_empty() => head
                    .iter()
                    .map(|(style, t)| (format!("{BOLD}{style}"), t.clone()))
                    .chain([(BOLD.into(), ":".into()), (String::new(), " ".into())])
                    .collect(),
                _ => Vec::new(),
            };
            line.extend(cell.iter().cloned());
            out.extend(wrap(&line, cells));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::unstyled;

    fn plain(src: &str, cells: usize) -> Vec<String> {
        lines(src, cells).iter().map(|l| unstyled(l)).collect()
    }

    #[test]
    fn blocks_are_one_blank_line_apart() {
        let got = plain(
            "# Lighthouse\nKeeps the\nlight on.\n\n- one\n- two\n  - deep\n\n```sh\na  b\n```\n",
            40,
        );
        assert_eq!(
            got,
            [
                "Lighthouse",
                "",
                "Keeps the light on.",
                "",
                "\u{2022} one",
                "\u{2022} two",
                "  \u{25e6} deep",
                "",
                "\u{2503} a  b",
            ]
        );
    }

    /// What most READMEs open with: centred HTML, a logo and badges.
    #[test]
    fn html_is_stripped_and_badges_leave_no_hole() {
        let src = "<div align=\"center\">\n<img src=\"logo.png\" alt=\"A lamp\">\n<h1>Lighthouse</h1>\n</div>\n\n\
                   [![ci](https://img.shields.io/x)](https://x) ![build](https://github.com/o/r/workflows/ci/badge.svg)\n\n\
                   <!-- toc\n# not a heading -->\n\nWords &amp; more.\n";
        assert_eq!(
            plain(src, 60),
            ["[picture: A lamp]", "Lighthouse", "", "Words & more."]
        );
    }

    #[test]
    fn alerts_quotes_and_numbers_keep_their_indent_when_they_wrap() {
        assert_eq!(
            plain("> [!TIP]\n> Add the flag to see it.\n", 14),
            [
                "\u{2503} Tip",
                "\u{2503} Add the flag",
                "\u{2503} to see it."
            ]
        );
        assert_eq!(
            plain("9. first thing here\n10. next\n", 14),
            ["9. first thing", "   here", "10. next"]
        );
    }

    /// No line but code is wider than it was told, whatever is in it.
    #[test]
    fn everything_but_code_fits() {
        let src = "A paragraph with a **bold run** and a `code span` in it.\n\n\
                   https://example.com/a/very/long/address/that/has/no/spaces\n\n\
                   \u{6f2e}\u{306e}\u{706f}\u{53f0}\u{306f}\u{5149}\u{308a}\u{7d9a}\u{3051}\u{308b}\u{6e2f}\u{306e}\u{706f}\u{53f0}\n\n\
                   | Pin | Drives |\n| --- | --- |\n| 4 | the lamp motor, slowly and for a long time |\n";
        for cells in [12, 20, 33, 90] {
            for l in lines(src, cells) {
                assert!(width(&l) <= cells, "{cells}: {:?}", unstyled(&l));
            }
        }
    }

    #[test]
    fn a_table_keeps_its_columns() {
        assert_eq!(
            plain("| Pin | Drives |\n| --- | --- |\n| 4 | lamp |\n", 40),
            [
                "Pin \u{2502} Drives",
                "\u{2500}\u{2500}\u{2500}\u{2500}\u{253c}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}",
                "4   \u{2502} lamp",
            ]
        );
    }

    /// Too many columns for the pane: a list, not words cut into pieces.
    #[test]
    fn a_table_too_wide_for_its_columns_is_a_list() {
        let src = "| Function | Before | After | |\n| --- | --- | --- | --- |\n\
                   | insert_ahash | 18,865 ns | 8,020 ns | |\n| lookup | 32,351 ns | 4,792 ns | fast |\n";
        assert_eq!(
            plain(src, 26),
            [
                "Function: insert_ahash",
                "Before: 18,865 ns",
                "After: 8,020 ns",
                "",
                "Function: lookup",
                "Before: 32,351 ns",
                "After: 4,792 ns",
                "fast",
            ]
        );
    }

    /// Somebody else's text: it must not reach the terminal as commands.
    #[test]
    fn a_readme_cannot_drive_the_terminal() {
        let src = "hi \x1b]52;c;aGk=\x07there\x1b[2J\r\n\n```\n\x1b[31mred\x1b[0m \x07\n```\n";
        for l in lines(src, 60) {
            assert!(!unstyled(&l).chars().any(char::is_control), "{l:?}");
            assert!(!l.contains("\x1b]") && !l.contains("\x1b[2J") && !l.contains("\x1b[31m"));
        }
    }
}
