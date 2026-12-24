//! What does this document link to, and what is behind the link?
//!
//! A README is the way into a repository's other documents. Where Neovim draws
//! one it has a cursor, and `enter` on a link under it goes where the link does
//! (`readme::ReadmePane::on_pane`): a document of the repository opens in a
//! screen like this one, and `-` comes back, as from any screen.
//!
//! Which link the cursor is on is read from the text here (`Map::at`), by the
//! byte Neovim says it is at. Neovim is never asked what a link says.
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
use crate::nvim::Spot;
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

/// What a document says about getting around in it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Map {
    /// The headings, in the order they are written.
    pub headings: Vec<Heading>,
    /// Every place a link is written, in the order they start: its bytes in the
    /// text, and where it goes.
    written: Vec<(Range<usize>, Goes)>,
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
        // The links being read, each with where it starts. An `<a>` is one too.
        let mut open: Vec<(String, usize)> = Vec::new();
        let mut heading: Option<(String, u8, usize)> = None;
        let close = |map: &mut Self, (dest, from): (String, usize), to| {
            if let Some(goes) = goes(repo, path, &dest) {
                map.written.push((from..to, goes));
            }
        };
        let opts = Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_GFM;
        for (event, range) in Parser::new_ext(text, opts).into_offset_iter() {
            match event {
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
                    open.push((dest, range.start));
                }
                Event::End(TagEnd::Link) => {
                    if let Some(link) = open.pop() {
                        close(&mut map, link, range.end);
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
                            open.push((href.into(), from));
                        } else if tag == "/a" {
                            if let Some(link) = open.pop() {
                                close(&mut map, link, from + end + 1);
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

    /// Where the link written at `at` goes, a line from 1 and a byte of it,
    /// and where that writing of it is. The innermost, where one is inside
    /// another.
    pub fn at(&self, at: (usize, usize)) -> Option<(&Goes, Spot)> {
        let byte = self.byte(at);
        let on = self.written.iter().rfind(|(b, _)| b.contains(&byte));
        on.map(|(b, goes)| (goes, self.spot(b.start, b.end)))
    }

    /// The next link written after `at`, or the last one before it. `None`
    /// past the last and before the first: the cursor does not go round.
    pub fn beside(&self, at: (usize, usize), after: bool) -> Option<Spot> {
        let byte = self.byte(at);
        let found = match after {
            true => self.written.iter().find(|(b, _)| b.start > byte),
            false => self.written.iter().rfind(|(b, _)| b.end <= byte),
        };
        found.map(|(b, _)| self.spot(b.start, b.end))
    }

    pub fn has_links(&self) -> bool {
        !self.written.is_empty()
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
            self.page.show(Spot::heading(line));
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
                    self.page.show(Spot::heading(line));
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
                ("[![build](b.svg)](ci.md)", to("ci.md")),
                ("[a **b** `c`][r]", to("ref.md")),
                ("<a href=\"html.md\"><b>In HTML</b></a>", to("html.md")),
                ("[x](ci.md)", to("ci.md")),
                ("<https://example.com>", web("https://example.com").unwrap()),
            ]
        );
    }

    /// The cursor is a line and a byte of it, and a link is wherever it is
    /// written: twice, over two lines, and inside another.
    #[test]
    fn the_link_under_the_cursor_is_found_by_its_bytes() {
        let text = "# T\n\nSee [the\nwiring](docs/w.md) and [x](https://example.com).\n\n\
                    Again: [wiring](docs/w.md).\r\n\u{e9} [![b](b.svg)](ci.md)\n";
        let map = Map::of(REPO, "README.md", text);
        let on = |at| map.at(at).map(|(goes, _)| goes.clone());
        let wiring = doc("docs/w.md", None);
        assert_eq!(on((3, 3)), None, "the space before it");
        assert_eq!(on((3, 4)), wiring);
        assert_eq!(on((4, 0)), wiring, "its second line");
        assert_eq!(on((4, 17)), wiring, "its last byte");
        assert_eq!(on((4, 18)), None, "one past its end");
        assert_eq!(on((4, 23)), web("https://example.com"));
        // Found again where it is written again.
        let (again, spot) = map.at((6, 10)).unwrap();
        assert_eq!((Some(again.clone()), spot.line, spot.from), (wiring, 6, 7));
        // Bytes, as Neovim counts them: the accent is two.
        assert_eq!(on((7, 2)), None);
        assert_eq!(on((7, 3)), doc("ci.md", None));
        // A line that is not there is the last one, not a panic.
        assert_eq!(on((99, 0)), None);

        let whole = map.at((4, 0)).unwrap().1;
        assert_eq!(
            (whole.line, whole.from, whole.to_line, whole.to),
            (3, 4, 4, 18)
        );
    }

    /// `]` and `[`: from anywhere to the next link, and from a link to the
    /// one beside it. Never round the end.
    #[test]
    fn the_next_link_is_by_where_it_is_written() {
        let text = "[a](a.md) then [b](b.md)\nand [a](a.md)\n";
        let map = Map::of(REPO, "README.md", text);
        let go = |at, after| map.beside(at, after).map(|s| (s.line, s.from));
        assert_eq!(go((1, 0), true), Some((1, 15)), "from on the first");
        assert_eq!(go((1, 10), true), Some((1, 15)), "from between");
        assert_eq!(go((1, 15), true), Some((2, 4)));
        assert_eq!(go((2, 4), true), None);
        assert_eq!(go((2, 4), false), Some((1, 15)));
        assert_eq!(go((1, 20), false), Some((1, 0)), "from inside the second");
        assert_eq!(go((1, 0), false), None);
        assert!(map.has_links());
        assert!(!Map::of(REPO, "README.md", "none").has_links());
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
