//! What does this document link to, and what is behind the link?
//!
//! A README is the way into a repository's other documents. Where Neovim draws
//! one, a row of it is shaded and one link on that row is marked, and `enter`
//! goes where the link does (`readme::ReadmePane::on_pane`): a document of the
//! repository opens in a screen like this one, and `-` comes back, as from any
//! screen.
//!
//! Which links are on the row is read from the text here (`Map::on`), by the
//! bytes Neovim says the row has. Neovim is never asked what a link says.
//!
//! The screen is the document beside its headings, since a screen with a pane
//! has a list. Not its links, which it had first: a link is followed where it
//! is read, and a list of them was a second place to look for it.
//!
//! The document is a stranger's. A path that leaves the repository is no link,
//! and of the addresses only http and https are.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use tui_core::{nav::Action, Canvas, Flow, FooterItem, Pane, Row, Screen, Tick};

use crate::gh::{percent, Fetcher, Maybe};
use crate::keys::{key, note, said};
use crate::markdown::attr;
use crate::nvim::{self, Drawn, Place, Shown, Spot, Words};
use crate::paint::idx;
use crate::readme::ReadmePane;

/// Where a link goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Goes {
    /// Another markdown file of the repository, by its path from the root.
    Doc {
        path: String,
        anchor: Option<String>,
    },
    /// A heading of this one, by its anchor.
    Here(String),
    /// Anything a browser has to show.
    Web(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Heading {
    pub title: String,
    /// 1 for `#`, to 6.
    pub level: u8,
    /// The line it is on, from 1.
    pub line: usize,
    /// What a link to it ends in, as GitHub makes it.
    pub anchor: String,
}

/// A cell of a table, as what of it shows.
#[derive(Debug, Default, PartialEq, Eq)]
struct Cell {
    /// Without its spaces: the plugin breaks its lines at them.
    says: String,
    /// Which bytes of that are a link, and the byte of the text it starts at.
    links: Vec<(Range<usize>, usize)>,
}

/// A row of a table while it is read.
#[derive(Default)]
struct Reading {
    line: usize,
    says: String,
    cells: Vec<Cell>,
    cell: Cell,
    /// How long the row and the cell were when a link began.
    link: (usize, usize),
}

impl Reading {
    fn says(&mut self, text: &str) {
        self.says.push_str(text);
        let shows = text.chars().filter(|c| !c.is_whitespace());
        self.cell.says.extend(shows);
    }

    fn link_begins(&mut self) {
        self.link = (self.says.len(), self.cell.says.len());
    }

    /// The link that began is over. It starts at the byte `from` of the text.
    fn link_ends(&mut self, from: usize) -> Option<Words> {
        let (before, text) = self.says.split_at(self.link.0);
        let text = text.trim().to_string();
        let bytes = self.link.1..self.cell.says.len();
        self.cell.links.push((bytes, from));
        let before = before.matches(&text).count();
        (!text.is_empty()).then_some(Words { text, before })
    }

    fn cell_ends(&mut self) {
        self.says.push(' ');
        self.cells.push(std::mem::take(&mut self.cell));
    }
}

/// What a document says about getting around in it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Map {
    /// The headings, in the order they are written.
    pub headings: Vec<Heading>,
    /// Every place a link is written, in the order they start: the bytes of it that
    /// show, and where it goes. Not its address: Neovim hides that and still wraps at
    /// it, so a row can hold nothing else.
    written: Vec<(Range<usize>, Goes)>,
    /// What the links in tables say, by the byte each starts at.
    words: Vec<(usize, Words)>,
    /// The rows of the tables, by the line each is on.
    tables: Vec<(usize, Vec<Cell>)>,
    /// The code blocks: the lines of each, fences and all, and what is in it.
    blocks: Vec<(Range<usize>, String)>,
    /// The byte each line starts at.
    starts: Vec<usize>,
    /// Every anchor, and the line it is on, from 1.
    anchors: Vec<(String, usize)>,
}

impl Map {
    /// Read `text`, which is `path` in `repo`.
    pub fn of(repo: &str, path: &str, text: &str) -> Self {
        let mut map = Self::default();
        map.starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        // The links being read, each with the bytes of it that show, as far as they are
        // read. An `<a>` is one too, and all between its tags shows.
        let mut open: Vec<(String, Range<usize>)> = Vec::new();
        let mut row: Option<Reading> = None;
        let mut code: Option<(usize, String)> = None;
        let mut heading: Option<(String, u8, usize)> = None;
        let close =
            |map: &mut Self, row: &mut Option<Reading>, (dest, shown): (String, Range<usize>)| {
                let words = text[shown.clone()].trim();
                // `[](url)` shows nothing to go to.
                if let Some(goes) = goes(repo, path, &dest).filter(|_| !words.is_empty()) {
                    let from = words.as_ptr() as usize - text.as_ptr() as usize;
                    map.written.push((from..from + words.len(), goes));
                    if let Some(words) = row.as_mut().and_then(|row| row.link_ends(from)) {
                        map.words.push((from, words));
                    }
                }
            };
        let opts = Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_GFM;
        for (event, range) in Parser::new_ext(text, opts).into_offset_iter() {
            if let Event::Text(_) | Event::Code(_) | Event::Start(Tag::Image { .. }) = &event {
                if let Some((_, shown)) = open.last_mut() {
                    let from = if shown.start == shown.end {
                        range.start
                    } else {
                        shown.start
                    };
                    *shown = from..range.end.max(shown.end);
                }
            }
            if let (Event::Text(t) | Event::Code(t), Some(row)) = (&event, &mut row) {
                row.says(t);
            }
            if let (Event::Text(t), Some((_, says))) = (&event, &mut code) {
                says.push_str(t);
            }
            match event {
                Event::Start(Tag::CodeBlock(_)) => {
                    let line = map.spot(range.start, range.start).line;
                    code = Some((line, String::new()));
                }
                Event::End(TagEnd::CodeBlock) => {
                    if let Some((line, says)) = code.take() {
                        let end = text[..range.end].trim_end().len();
                        let last = map.spot(end, end).line;
                        map.blocks.push((line..last + 1, says));
                    }
                }
                Event::Start(Tag::TableHead | Tag::TableRow) => {
                    row = Some(Reading {
                        line: map.spot(range.start, range.start).line,
                        ..Reading::default()
                    });
                }
                Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                    map.tables.extend(row.take().map(|r| (r.line, r.cells)));
                }
                Event::End(TagEnd::TableCell) => {
                    if let Some(row) = &mut row {
                        row.cell_ends();
                    }
                }
                Event::Start(Tag::Link {
                    dest_url,
                    link_type,
                    ..
                }) => {
                    // `<sam@example.com>` comes without its `mailto:`, and would
                    // read as a file of that name.
                    let dest = match link_type {
                        LinkType::Email => format!("mailto:{dest_url}"),
                        _ => dest_url.into_string(),
                    };
                    open.push((dest, range.start..range.start));
                    if let Some(row) = &mut row {
                        row.link_begins();
                    }
                }
                Event::End(TagEnd::Link) => {
                    if let Some(link) = open.pop() {
                        close(&mut map, &mut row, link);
                    }
                }
                Event::Start(Tag::Heading { level, .. }) => {
                    heading = Some((String::new(), level as u8, range.start));
                }
                Event::End(TagEnd::Heading(_)) => {
                    if let Some((title, level, at)) = heading.take() {
                        map.heading(&title, level, map.spot(at, at).line);
                    }
                }
                Event::Text(t) | Event::Code(t) => {
                    if let Some((title, ..)) = &mut heading {
                        title.push_str(&t);
                    }
                }
                Event::Html(html) | Event::InlineHtml(html) => {
                    let mut rest = &html[..];
                    while let Some(at) = rest.find('<') {
                        let tagged = &rest[at..];
                        let from = range.start + (html.len() - tagged.len());
                        let Some(end) = tagged.find('>') else { break };
                        let tag = &tagged[1..end];
                        rest = &tagged[end + 1..];
                        for name in ["id", "name"] {
                            let anchor = attr(tag, name);
                            if !anchor.is_empty() {
                                let line = map.spot(from, from).line;
                                map.anchors.push((anchor.to_lowercase(), line));
                            }
                        }
                        let href = attr(tag, "href");
                        if tag.starts_with("a ") && !href.is_empty() {
                            let inside = from + end + 1;
                            open.push((href.into(), inside..inside));
                            if let Some(row) = &mut row {
                                row.link_begins();
                            }
                        } else if tag == "/a" {
                            if let Some((href, shown)) = open.pop() {
                                close(&mut map, &mut row, (href, shown.start..from));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        map.written.sort_by_key(|(bytes, _)| bytes.start);
        map
    }

    /// The bytes `from..to` of the text as lines and the bytes of them.
    fn spot(&self, from: usize, to: usize) -> Spot {
        let place = |byte: usize| {
            let line = self.starts.partition_point(|start| *start <= byte).max(1);
            (line, byte - self.starts[line - 1])
        };
        let ((line, from), (to_line, to)) = (place(from), place(to));
        Spot {
            line,
            from,
            to_line,
            to,
        }
    }

    /// The byte of the text that the byte `col` of `line` is. Lines from 1.
    fn byte(&self, (line, col): (usize, usize)) -> usize {
        let line = line.clamp(1, self.starts.len());
        self.starts[line - 1] + col
    }

    /// The links that show on a row, in the order they are read, and where each is.
    ///
    /// One that goes on in the next row is on both, or it could be lit on a row and out of
    /// reach there.
    pub fn on(&self, row: Place) -> Vec<Spot> {
        let (from, to) = (
            self.byte((row.line, row.from)),
            self.byte((row.line, row.to)),
        );
        let on = |b: &&(Range<usize>, Goes)| b.0.start <= to && b.0.end > from;
        let shown = self.written.iter().filter(on);
        shown.map(|(b, _)| self.spot(b.start, b.end)).collect()
    }

    /// The links on the row the keys are on, in the order they are read, and where each
    /// shows when that is not where it is written.
    pub fn shown(&self, at: &nvim::At) -> Vec<(Spot, Option<Shown>)> {
        match at {
            nvim::At::Drawn(drawn) => self.drawn(drawn).unwrap_or_default(),
            nvim::At::Text(place) => {
                let words = |spot| (spot, self.words(spot).map(Shown::Words));
                self.on(*place).into_iter().map(words).collect()
            }
        }
    }

    /// The links on a drawn row of a table, or `None` when it cannot be told.
    ///
    /// The plugin sets each cell in lines of its own, so what a row says is the next stretch
    /// of every cell of a table's row, and it is read off from the first one drawn. When a
    /// row says something else, nothing on it is known to be a link: a wrong one could be
    /// opened.
    fn drawn(&self, at: &Drawn) -> Option<Vec<(Spot, Option<Shown>)>> {
        let hidden = |(line, _): &&(usize, Vec<Cell>)| (at.first..=at.last).contains(line);
        let mut tables = self.tables.iter().filter(hidden);
        let (mut cells, mut read): (&[Cell], Vec<usize>) = (&[], Vec::new());
        let mut links: Vec<(usize, Range<usize>)> = Vec::new();
        for row in at.rows.get(..=at.nth)? {
            links.clear();
            if row.contains(['─', '━', '═']) {
                continue;
            }
            if cells
                .iter()
                .zip(&read)
                .all(|(c, read)| *read == c.says.len())
            {
                cells = &tables.next()?.1;
                read = vec![0; cells.len()];
            }
            // What is before the first border and after the last is no cell.
            let edges: Vec<usize> = row.match_indices('│').map(|(at, _)| at).collect();
            if edges.len() != cells.len() + 1 {
                return None;
            }
            for ((cell, read), edge) in cells.iter().zip(&mut read).zip(edges.windows(2)) {
                let from = edge[0] + '│'.len_utf8();
                for (i, c) in row[from..edge[1]].char_indices() {
                    if !cell.says[*read..].starts_with(c) {
                        // An icon, or the space round it, is the plugin's own.
                        if c.is_alphanumeric() {
                            return None;
                        }
                        continue;
                    }
                    let link = cell.links.iter().find(|(bytes, _)| bytes.contains(read));
                    if let Some((_, link)) = link {
                        let (on, end) = (from + i, from + i + c.len_utf8());
                        match links.last_mut().filter(|(last, _)| last == link) {
                            Some((_, bytes)) => bytes.end = end,
                            None => links.push((*link, on..end)),
                        }
                    }
                    *read += c.len_utf8();
                }
            }
        }
        let spot = |(from, shown): (usize, Range<usize>)| {
            let (bytes, _) = self.written.iter().find(|(b, _)| b.start == from)?;
            Some((self.spot(bytes.start, bytes.end), Some(Shown::Bytes(shown))))
        };
        Some(links.into_iter().filter_map(spot).collect())
    }

    /// The code block a row is in, as GitHub's copy button has it. Without the last line
    /// break, which would run the command where it is pasted.
    pub fn code(&self, at: &nvim::At) -> Option<&str> {
        let nvim::At::Text(Place { line, .. }) = at else {
            return None;
        };
        let at = self.blocks.iter().find(|(lines, _)| lines.contains(line));
        at.map(|(_, says)| says.trim_end_matches('\n'))
    }

    /// What the link at `spot` says, when it is in a table.
    fn words(&self, spot: Spot) -> Option<Words> {
        let from = self.byte((spot.line, spot.from));
        let at = self.words.iter().find(|(b, _)| *b == from);
        at.map(|(_, words)| words.clone())
    }

    /// Where the link at `spot`, one `on` answered, goes.
    pub fn goes(&self, spot: Spot) -> Option<&Goes> {
        let from = self.byte((spot.line, spot.from));
        let at = self.written.iter().find(|(b, _)| b.start == from);
        at.map(|(_, goes)| goes)
    }

    /// The anchor GitHub gives a heading: its words in lower case with hyphens
    /// for spaces, no punctuation, and a number from the second alike on.
    fn heading(&mut self, title: &str, level: u8, line: usize) {
        let slug: String = title
            .trim()
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
            .map(|c| if c == ' ' { '-' } else { c })
            .collect();
        let taken = |s: &str| self.anchors.iter().any(|(a, _)| a == s);
        let mut anchor = slug.clone();
        let mut n = 0;
        while taken(&anchor) {
            n += 1;
            anchor = format!("{slug}-{n}");
        }
        self.anchors.push((anchor.clone(), line));
        let title = crate::logs::plain(title);
        self.headings.push(Heading {
            title: title.split_whitespace().collect::<Vec<_>>().join(" "),
            level,
            line,
            anchor,
        });
    }

    pub fn line_of(&self, anchor: &str) -> Option<usize> {
        let anchor = anchor.to_lowercase();
        let found = self.anchors.iter().find(|(a, _)| *a == anchor);
        found.map(|(_, line)| *line)
    }
}

/// `%20` and the like as what they stand for.
fn decoded(s: &str) -> String {
    let (bytes, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| s.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(bytes[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where `dest` goes when it is written in `path` of `repo`, as on github.com:
/// from the document's folder, or from the root after a `/`. `None` for what is
/// not followed: a path out of the repository, and any scheme but the web's.
fn goes(repo: &str, path: &str, dest: &str) -> Option<Goes> {
    let dest = dest.trim();
    if dest.is_empty() || dest.chars().any(char::is_control) {
        return None;
    }
    let lower = dest.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Some(own(repo, dest).unwrap_or_else(|| Goes::Web(dest.into())));
    }
    if dest.starts_with("//") {
        return Some(Goes::Web(format!("https:{dest}")));
    }
    let scheme = dest.split(['/', '?', '#']).next().unwrap_or_default();
    if scheme.contains(':') {
        return None;
    }
    let (file, anchor) = dest.split_once('#').unwrap_or((dest, ""));
    let anchor = decoded(anchor);
    let file = decoded(file.split('?').next().unwrap_or_default());
    if file.is_empty() {
        return (!anchor.is_empty()).then_some(Goes::Here(anchor));
    }
    let mut at: Vec<&str> = match file.starts_with('/') {
        true => Vec::new(),
        false => path.split('/').collect(),
    };
    // The document's own name is not a folder.
    at.pop();
    for part in file.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                at.pop()?;
            }
            part => at.push(part),
        }
    }
    let to = at.join("/");
    if to == path && !anchor.is_empty() {
        return Some(Goes::Here(anchor));
    }
    let anchor = Some(anchor).filter(|a| !a.is_empty());
    if crate::readme::is_markdown(&to) {
        return Some(Goes::Doc { path: to, anchor });
    }
    let hash = anchor.map_or(String::new(), |a| format!("#{}", percent(&a, b"")));
    Some(Goes::Web(format!("{}{hash}", on_github(repo, &to))))
}

/// A document of this repository linked by its whole address. Only on the
/// branch everybody reads: a link to a tag or a commit means that version.
fn own(repo: &str, url: &str) -> Option<Goes> {
    let rest = url.strip_prefix("https://github.com/")?;
    let (owner, rest) = rest.split_once('/')?;
    let (name, rest) = rest.split_once('/')?;
    let (branch, file) = rest.strip_prefix("blob/")?.split_once('/')?;
    let same = format!("{owner}/{name}").eq_ignore_ascii_case(repo);
    if !same || !matches!(branch, "HEAD" | "main" | "master") {
        return None;
    }
    match goes(repo, "", &format!("/{file}"))? {
        doc @ Goes::Doc { .. } => Some(doc),
        _ => None,
    }
}

/// A file or folder on github.com, whatever the default branch is called.
fn on_github(repo: &str, path: &str) -> String {
    format!(
        "https://github.com/{repo}/blob/HEAD/{}",
        percent(path, b"/")
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Heading(usize),
    /// The one row there is when there are no headings to list.
    Nothing,
}

pub struct Doc {
    repo: String,
    /// The path asked for, which names the screen before the answer is here.
    path: String,
    fetch: Arc<Fetcher>,
    page: ReadmePane,
    /// The heading the link that opened this named, until it is gone to.
    anchor: Option<String>,
    sel: usize,
    epoch_seen: u64,
    status: String,
}

impl Doc {
    /// The README, which the screen this opens over has already.
    pub fn readme(repo: &str, path: &str, clone: Option<PathBuf>, fetch: Arc<Fetcher>) -> Self {
        let page = ReadmePane::new(repo, clone, Arc::clone(&fetch));
        Self::with(repo, path, fetch, page, None)
    }

    /// The document at `path`, opened at the heading `anchor` names.
    pub fn linked(
        repo: &str,
        path: &str,
        anchor: Option<String>,
        clone: Option<PathBuf>,
        fetch: Arc<Fetcher>,
    ) -> Self {
        let page = ReadmePane::doc(repo, path, clone, Arc::clone(&fetch));
        Self::with(repo, path, fetch, page, anchor)
    }

    fn with(
        repo: &str,
        path: &str,
        fetch: Arc<Fetcher>,
        mut page: ReadmePane,
        anchor: Option<String>,
    ) -> Self {
        page.ask();
        let mut me = Self {
            repo: repo.into(),
            path: path.into(),
            epoch_seen: fetch.epoch(),
            fetch,
            page,
            anchor,
            sel: 0,
            status: String::new(),
        };
        me.sync();
        me
    }

    fn sync(&mut self) {
        let on = self.heading(self.sel).map(|h| h.anchor.clone());
        // Never "there is none": something said there is one.
        if !self.page.sync(false) {
            return;
        }
        // The same heading in the text that came, wherever it is now.
        let headings = &self.page.map.headings;
        let same = on.and_then(|on| headings.iter().position(|h| h.anchor == on));
        self.sel = same.unwrap_or(0);
        if !matches!(self.page.readme, Maybe::Got(_)) {
            return;
        }
        if let Some(anchor) = self.anchor.take() {
            let named = |h: &Heading| h.anchor.eq_ignore_ascii_case(&anchor);
            if let Some(row) = self.page.map.headings.iter().position(named) {
                self.sel = row;
            }
            self.go_to(&anchor);
        }
    }

    /// Show the heading `anchor` names, or say why not.
    fn go_to(&mut self, anchor: &str) {
        if let Err(why) = self.page.go_to(anchor) {
            self.status = why;
        }
    }

    fn at(&self, row: usize) -> At {
        match row < self.page.map.headings.len() {
            true => At::Heading(row),
            false => At::Nothing,
        }
    }

    fn heading(&self, row: usize) -> Option<&Heading> {
        match self.at(row) {
            At::Heading(i) => self.page.map.headings.get(i),
            At::Nothing => None,
        }
    }

    /// What `o` opens for a row: this document, at the row's heading.
    fn url(&self, row: usize) -> String {
        let here = on_github(&self.repo, &self.path);
        match self.heading(row) {
            Some(h) => format!("{here}#{}", percent(&h.anchor, b"")),
            None => here,
        }
    }
}

impl Screen for Doc {
    fn title(&self) -> String {
        format!("{} \u{b7} {}", self.repo, crate::logs::plain(&self.path))
    }

    fn initial_sel(&self) -> usize {
        self.sel
    }

    fn focus(&mut self, sel: usize) {
        // Told again about the row it is on, it would take a page somebody
        // scrolled back to the heading.
        if sel == self.sel {
            return;
        }
        self.sel = sel;
        self.status.clear();
        if let Some(line) = self.heading(sel).map(|h| h.line) {
            self.page.show(line);
        }
    }

    fn tick(&mut self) -> Tick {
        if self.fetch.landed(&mut self.epoch_seen) {
            let was = self.sel;
            self.sync();
            return if self.sel == was {
                Tick::Changed
            } else {
                Tick::Retarget
            };
        }
        if let Some(t) = self.page.tick() {
            return t;
        }
        self.fetch.waiting()
    }

    fn rows(&mut self) -> Vec<Row> {
        let headings = &self.page.map.headings;
        if headings.is_empty() {
            return vec![match &self.page.readme {
                Maybe::Waiting => Row::leaf("asking github\u{2026}"),
                Maybe::Cannot(why) => Row::leaf("could not read the document")
                    .detail(why.clone())
                    .badged("!", idx::RED),
                Maybe::Got(_) => Row::leaf("no headings in this document"),
            }];
        }
        // A document that starts at `##` is not indented for it.
        let top = headings.iter().map(|h| h.level).min().unwrap_or(1);
        let row = |h: &Heading| {
            let mut r = Row::leaf(h.title.clone());
            r.depth = u16::from(h.level - top);
            r
        };
        headings.iter().map(row).collect()
    }

    fn canvas(&mut self) -> Option<&mut dyn Canvas> {
        self.page.canvas()
    }

    fn pane(&mut self, _sel: usize, cols: u16, rows: u16) -> Pane {
        self.page.leave();
        let mut lines = Vec::new();
        self.page.draw(cols, rows, &[], &mut lines);
        Pane { image: None, lines }
    }

    fn on_pane(&mut self, action: Action, _sel: usize) -> Flow {
        self.page.on_pane(action).unwrap_or(Flow::Continue)
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();
        if let Some(said) = self.page.act(action) {
            self.status = said;
            return Flow::Dirty;
        }
        match action {
            Action::Activate => match self.heading(sel).map(|h| h.line) {
                Some(line) => {
                    self.page.show(line);
                    if !self.page.drawn_by_nvim() {
                        // Text is scrolled by tui-core, which takes no line.
                        self.status = "scroll to it: only a document Neovim draws can jump".into();
                    }
                    Flow::Dirty
                }
                None => Flow::Continue,
            },
            Action::Key('o') => {
                self.status = crate::browse(&self.url(sel));
                Flow::Dirty
            }
            Action::Key('r') => {
                self.page.refresh();
                Flow::Dirty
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
        let mut items = match self.heading(self.sel) {
            Some(_) => vec![key("enter", "goes to it")],
            None => Vec::new(),
        };
        items.extend([key("o", "browser"), key("r", "refresh")]);
        Some(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gh::Got;
    use crate::readme::{doc_req, readme_req};
    use base64::{engine::general_purpose::STANDARD, Engine};

    const REPO: &str = "sam-dev/lighthouse";

    fn doc(path: &str, anchor: Option<&str>) -> Option<Goes> {
        Some(Goes::Doc {
            path: path.into(),
            anchor: anchor.map(String::from),
        })
    }

    fn web(url: &str) -> Option<Goes> {
        Some(Goes::Web(url.into()))
    }

    /// From the document's folder, or from the root after a `/`, as on GitHub.
    #[test]
    fn a_path_is_followed_from_the_document_it_is_in() {
        let from = |dest| goes(REPO, "docs/guide/start.md", dest);
        assert_eq!(from("next.md"), doc("docs/guide/next.md", None));
        assert_eq!(
            from("./a%20b.md#Usage"),
            doc("docs/guide/a b.md", Some("Usage"))
        );
        assert_eq!(from("../wiring.md?plain=1"), doc("docs/wiring.md", None));
        assert_eq!(from("/README.md"), doc("README.md", None));
        assert_eq!(from("#usage"), Some(Goes::Here("usage".into())));
        assert_eq!(from("start.md#usage"), Some(Goes::Here("usage".into())));
        assert_eq!(
            from("../../src/main.rs#L3"),
            web("https://github.com/sam-dev/lighthouse/blob/HEAD/src/main.rs#L3")
        );
    }

    #[test]
    fn a_whole_address_in_this_repository_is_a_document_too() {
        let from = |dest: &str| goes(REPO, "README.md", dest);
        let base = "https://github.com/Sam-Dev/lighthouse/blob";
        assert_eq!(
            from(&format!("{base}/main/docs/a.md#b")),
            doc("docs/a.md", Some("b"))
        );
        for other in [
            format!("{base}/v1.0/docs/a.md"),
            "https://github.com/sam-dev/buoys/blob/main/a.md".into(),
            "https://example.com/a.md".into(),
        ] {
            assert_eq!(from(&other), web(&other));
        }
    }

    /// The document is a stranger's.
    #[test]
    fn what_is_not_the_repository_or_the_web_is_no_link() {
        for bad in [
            "../secret.md",
            "docs/../../secret.md",
            "/../secret.md",
            "%2e%2e/secret.md",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "mailto:sam@example.com",
            "",
            "#",
        ] {
            assert_eq!(goes(REPO, "README.md", bad), None, "{bad}");
        }
    }

    #[test]
    fn links_are_read_however_they_are_written() {
        let text = "# Top\n\n[![build](b.svg)](ci.md) and [a **b** `c`][r]\n\n\
                    <p><a href=\"html.md\"><b>In HTML</b></a></p>\n\n\
                    Again [x](ci.md), <https://example.com>, <sam@example.com>.\n\n[r]: ref.md\n";
        let map = Map::of(REPO, "README.md", text);
        let written = |(bytes, goes): &(Range<usize>, Goes)| (&text[bytes.clone()], goes.clone());
        let found: Vec<(&str, Goes)> = map.written.iter().map(written).collect();
        let to = |path: &str| doc(path, None).unwrap();
        assert_eq!(
            found,
            [
                ("![build](b.svg)", to("ci.md")),
                ("a **b** `c`", to("ref.md")),
                ("<b>In HTML</b>", to("html.md")),
                ("x", to("ci.md")),
                ("https://example.com", web("https://example.com").unwrap()),
            ]
        );
    }

    /// What `h` and `l` go along is what shows on the row: a link that wraps is on both of
    /// its rows, and a row that holds nothing of one but its hidden address has none.
    #[test]
    fn the_links_of_a_row_are_the_ones_that_show_on_it() {
        let text = "# T\n\nSee [the\nwiring](docs/w.md) and [x](https://example.com).\n\n\
                    \u{e9} [![b](b.svg)](ci.md) [](gone.md)\n";
        let map = Map::of(REPO, "README.md", text);
        let on = |line, from, to| -> Vec<Goes> {
            let spots = map.on(Place { line, from, to });
            let goes = spots.into_iter().filter_map(|s| map.goes(s)).cloned();
            goes.collect()
        };
        let wiring = doc("docs/w.md", None).unwrap();
        let example = web("https://example.com").unwrap();
        assert_eq!(on(1, 0, 2), [], "a heading");
        assert_eq!(on(3, 0, 3), [], "up to the bracket");
        assert_eq!(on(3, 0, 7), std::slice::from_ref(&wiring));
        assert_eq!(on(4, 0, 47), [wiring.clone(), example.clone()], "both");
        assert_eq!(on(4, 0, 0), [wiring], "a row of one letter of it");
        assert_eq!(on(4, 8, 17), [], "only its address");
        assert_eq!(on(4, 24, 24), [example]);
        // Bytes, as Neovim counts them: the accent is two. Nothing shows of the last one.
        assert_eq!(on(6, 0, 40), [doc("ci.md", None).unwrap()]);
        // A line that is not there is the last one, not a panic.
        assert_eq!(on(99, 0, 0), []);

        let whole = map.on(Place {
            line: 4,
            from: 0,
            to: 5,
        })[0];
        assert_eq!(
            (whole.line, whole.from, whole.to_line, whole.to),
            (3, 5, 4, 6)
        );
    }

    #[test]
    fn anchors_are_githubs() {
        let text = "# What's `new`?\n\n## Setup\n\n<a name=\"Old\"></a>\n\n## Setup\n\n\
                    ## \u{dc}ber uns_2\n";
        let map = Map::of(REPO, "README.md", text);
        for (anchor, line) in [
            ("whats-new", 1),
            ("setup", 3),
            ("old", 5),
            ("Setup-1", 7),
            ("\u{fc}ber-uns_2", 9),
        ] {
            assert_eq!(map.line_of(anchor), Some(line), "{anchor}");
        }
        assert_eq!(map.line_of("setup-2"), None);
    }

    /// A wide table's rows are drawn where it has no lines. Each is the next stretch of the
    /// cells, and a link that goes on in the next row is on both.
    #[test]
    fn a_link_on_a_drawn_row_is_found_by_reading_the_cells_along() {
        let text = "| Key | Does |\n| - | - |\n\
                    | `a` | see the [wiring of the board](b.md) first |\n\
                    | `b` | [fuses](c.md), then [fuses](d.md) |\n";
        let map = Map::of("sam-dev/lighthouse", "README.md", text);
        let rows = [
            "│  a  │ \u{f0c1} see the wiring │",
            "│     │ of the board     │",
            "│     │ first            │",
            "├─────┼──────────────────┤",
            "│  b  │ fuses, then      │",
            "│     │ fuses            │",
        ];
        let on = |rows: &[&str], nth: usize| {
            let at = nvim::At::Drawn(Drawn {
                first: 3,
                last: 4,
                row: 0,
                rows: rows.iter().map(|row| row.to_string()).collect(),
                nth,
            });
            let links = map.shown(&at).into_iter().map(|(spot, shown)| {
                let Some(Shown::Bytes(bytes)) = shown else {
                    panic!("not where it is on the row");
                };
                let Some(Goes::Doc { path, .. }) = map.goes(spot) else {
                    panic!("goes nowhere");
                };
                (path.clone(), rows[nth][bytes].to_string())
            });
            links.collect::<Vec<_>>()
        };
        let link = |path: &str, says: &str| vec![(path.to_string(), says.to_string())];
        assert_eq!(on(&rows, 0), link("b.md", "wiring"));
        assert_eq!(on(&rows, 1), link("b.md", "of the board"));
        assert_eq!(on(&rows, 2), []);
        assert_eq!(on(&rows, 4), link("c.md", "fuses"));
        assert_eq!(on(&rows, 5), link("d.md", "fuses"));
        // Not what the table says, as when a link is drawn as its source.
        assert_eq!(on(&["│ a │ see other wiring │"], 0), []);
    }

    /// `yy` copies what GitHub's button does, from any row of the block.
    #[test]
    fn a_code_block_is_copied_whole() {
        let text = "a\n\n```bash\nmake\n\nmake install\n```\n\n- b\n\n  ```\n  c\n  ```\n\nd\n";
        let map = Map::of("sam-dev/lighthouse", "README.md", text);
        let on = |line| {
            let (from, to) = (0, 0);
            map.code(&nvim::At::Text(Place { line, from, to }))
        };
        for line in 3..=7 {
            assert_eq!(on(line), Some("make\n\nmake install"), "line {line}");
        }
        assert_eq!(on(12), Some("c"), "not the list's own spaces");
        for line in [1, 2, 8, 9, 14, 15] {
            assert_eq!(on(line), None, "line {line}");
        }
    }

    /// A table's links are known by what they say, since where they are written is not
    /// where they show, and by how often the row says the same before.
    #[test]
    fn a_link_in_a_table_has_its_words() {
        let text = "[out](a.md)\n\n| A | B |\n| - | - |\n\
                    | wiring | [`wiring` b](b.md) <a href=\"c.md\">fuses</a> |\n";
        let map = Map::of("sam-dev/lighthouse", "README.md", text);
        let words = |line: usize| {
            let to = text.lines().nth(line - 1).unwrap().len() - 1;
            let links = map.on(Place { line, from: 0, to });
            let words = links.iter().map(|l| map.words(*l));
            words.collect::<Vec<_>>()
        };
        assert_eq!(words(1), [None]);
        let said = |text: &str, before| {
            let text = text.into();
            Some(Words { text, before })
        };
        assert_eq!(words(5), [said("wiring b", 0), said("fuses", 0)]);
        assert_eq!(map.tables.len(), 2, "the head is a row too");
        let twice = "| A |\n| - |\n| wiring [wiring](b.md) |\n";
        let map = Map::of("sam-dev/lighthouse", "README.md", twice);
        let (line, from, to) = (3, 0, 24);
        let link = map.on(Place { line, from, to })[0];
        assert_eq!(map.words(link), said("wiring", 1));
    }

    /// The headings as the list has them: what they say without their
    /// markdown, and the anchor `o` opens.
    #[test]
    fn headings_are_listed_as_they_read() {
        let text = "## Set `up`\n\ntext\n\n### The [board](b.md)\n\n## Set up\n";
        let map = Map::of(REPO, "README.md", text);
        let listed: Vec<(&str, u8, usize, &str)> = map
            .headings
            .iter()
            .map(|h| (&*h.title, h.level, h.line, &*h.anchor))
            .collect();
        assert_eq!(
            listed,
            [
                ("Set up", 2, 1, "set-up"),
                ("The board", 3, 5, "the-board"),
                ("Set up", 2, 7, "set-up-1"),
            ]
        );
    }

    fn file(path: &str, text: &str) -> Got {
        Got::Json(Arc::new(serde_json::json!({
            "name": path.rsplit('/').next(), "path": path, "encoding": "base64",
            "content": STANDARD.encode(text),
        })))
    }

    fn readme(text: &str) -> Doc {
        let fetch = Arc::new(Fetcher::new(REPO));
        fetch.seed(readme_req(REPO), file("README.md", text));
        Doc::readme(REPO, "README.md", None, fetch)
    }

    fn linked(fetch: &Arc<Fetcher>, path: &str, anchor: Option<&str>) -> Doc {
        let anchor = anchor.map(String::from);
        Doc::linked(REPO, path, anchor, None, Arc::clone(fetch))
    }

    /// The rows and `at` are two readings of one list, in every shape of it.
    #[test]
    fn rows_and_at_agree() {
        let full = readme("## A\n\n### B\n\n## C\n");
        let waiting = linked(&full.fetch, "docs/a.md", None);
        let gone = doc_req(REPO, "docs/b.md");
        full.fetch.seed(gone, Got::Failed("HTTP 404".into()));
        let failed = linked(&full.fetch, "docs/b.md", None);
        for (mut d, headings, says) in [
            (full, 3, "A"),
            (readme("none"), 0, "no headings in this document"),
            (failed, 0, "could not read the document"),
            (waiting, 0, "asking github\u{2026}"),
        ] {
            let rows = d.rows();
            assert_eq!(rows.len(), headings.max(1), "{says}");
            assert_eq!(rows[0].label, says);
            for (i, row) in rows.iter().enumerate() {
                assert!(row.selectable, "{}", row.label);
                let title = d.heading(i).map(|h| h.title.clone());
                assert_eq!(title.is_some(), i < headings, "{}", row.label);
                assert!(title.is_none_or(|t| t == row.label));
            }
            // A row that stands for the headings is none of them.
            assert_eq!(d.at(headings), At::Nothing);
            assert!(matches!(
                d.on_action(Action::Activate, headings),
                Flow::Continue
            ));
        }
    }

    /// A document that starts at `##` is not indented for it.
    #[test]
    fn the_outline_is_indented_from_its_own_top() {
        let depths: Vec<u16> = readme("## A\n\n### B\n\n## C\n")
            .rows()
            .iter()
            .map(|r| r.depth)
            .collect();
        assert_eq!(depths, [0, 1, 0]);
    }

    /// A link to a heading of another document opens it on that heading's row.
    #[test]
    fn a_document_opens_on_the_heading_its_link_named() {
        let fetch = Arc::new(Fetcher::new(REPO));
        let text = "# Wiring\n\n## Pins\n\n## Fuses\n";
        fetch.seed(doc_req(REPO, "docs/w.md"), file("docs/w.md", text));
        assert_eq!(linked(&fetch, "docs/w.md", Some("Fuses")).initial_sel(), 2);
        assert_eq!(linked(&fetch, "docs/w.md", None).initial_sel(), 0);
        let gone = linked(&fetch, "docs/w.md", Some("gone"));
        assert_eq!(gone.initial_sel(), 0);
        assert!(gone.status.contains("no heading"), "{}", gone.status);
    }

    /// `o` is this document on github.com, at the heading the row is.
    #[test]
    fn o_opens_the_document_at_the_rows_heading() {
        let fetch = Arc::new(Fetcher::new(REPO));
        let text = "# Wiring\n\n## The fuses\n";
        fetch.seed(doc_req(REPO, "docs/w.md"), file("docs/w.md", text));
        let d = linked(&fetch, "docs/w.md", None);
        let here = "https://github.com/sam-dev/lighthouse/blob/HEAD/docs/w.md";
        assert_eq!(d.url(1), format!("{here}#the-fuses"));
        assert_eq!(linked(&fetch, "docs/x.md", None).url(0).len(), here.len());
    }

    /// Text is scrolled by tui-core: `enter` on a heading says why nothing moved.
    #[test]
    fn enter_on_a_heading_of_text_says_it_cannot_jump() {
        let mut d = readme("# A\n\n## B\n");
        assert!(matches!(d.on_action(Action::Activate, 1), Flow::Dirty));
        assert!(
            d.status.contains("only a document Neovim draws"),
            "{}",
            d.status
        );
    }
}
