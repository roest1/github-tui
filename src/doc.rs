//! What does this document link to, and what is behind the link?
//!
//! A README is the way into a repository's other documents, and in a pane its
//! links were only blue words. Here they are the list, with the document beside
//! them: `enter` on one opens the document it names in another screen like this
//! one, and `-` comes back, as from any screen.
//!
//! A list and not a cursor inside the document, because Neovim draws the
//! document and no key may reach it (`nvim`), and because text drawn without
//! Neovim has no cursor either. Moving in the list shows the link where it is
//! in the document, when Neovim is drawing it.
//!
//! The document is a stranger's. A path that leaves the repository is no link,
//! and of the addresses only http and https are.

use std::path::PathBuf;
use std::sync::Arc;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use tui_core::{nav::Action, Canvas, Flow, FooterItem, Pane, Row, Screen, Tick};

use crate::gh::{percent, Fetcher, Maybe};
use crate::keys::{key, note, said};
use crate::markdown::attr;
use crate::nvim::Spot;
use crate::paint::idx;
use crate::readme::{Readme, ReadmePane};

/// Where a link goes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Goes {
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
struct Link {
    text: String,
    goes: Goes,
    spot: Spot,
}

/// What a document says about getting around in it.
#[derive(Debug, Default)]
struct Map {
    links: Vec<Link>,
    /// Every anchor, and the line it is on, from 1.
    anchors: Vec<(String, usize)>,
}

impl Map {
    /// Read `text`, which is `path` in `repo`. A target linked twice is listed
    /// once, where it is first.
    fn of(repo: &str, path: &str, text: &str) -> Self {
        let mut map = Self::default();
        // The links being read, each with its text so far. An `<a>` is one too.
        let mut open: Vec<(String, String, usize)> = Vec::new();
        let mut heading: Option<(String, usize)> = None;
        let close = |map: &mut Self, (dest, said, from): (String, String, usize), to| {
            let Some(goes) = goes(repo, path, &dest) else {
                return;
            };
            if map.links.iter().any(|l| l.goes == goes) {
                return;
            }
            let said = crate::logs::plain(&said);
            let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
            map.links.push(Link {
                text: if said.is_empty() {
                    crate::logs::plain(&dest)
                } else {
                    said
                },
                goes,
                spot: spot(text, from, to),
            });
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
                    open.push((dest, String::new(), range.start));
                }
                Event::End(TagEnd::Link) => {
                    if let Some(link) = open.pop() {
                        close(&mut map, link, range.end);
                    }
                }
                Event::Start(Tag::Heading { .. }) => heading = Some((String::new(), range.start)),
                Event::End(TagEnd::Heading(_)) => {
                    if let Some((title, at)) = heading.take() {
                        map.heading(&title, spot(text, at, at).line);
                    }
                }
                Event::Text(t) | Event::Code(t) => {
                    open.iter_mut().for_each(|(_, said, _)| said.push_str(&t));
                    if let Some((title, _)) = &mut heading {
                        title.push_str(&t);
                    }
                }
                Event::SoftBreak | Event::HardBreak => {
                    open.iter_mut().for_each(|(_, said, _)| said.push(' '));
                }
                Event::Html(html) | Event::InlineHtml(html) => {
                    let mut rest = &html[..];
                    while let Some(at) = rest.find('<') {
                        let (words, tagged) = rest.split_at(at);
                        open.iter_mut()
                            .for_each(|(_, said, _)| said.push_str(words));
                        let from = range.start + (html.len() - tagged.len());
                        let Some(end) = tagged.find('>') else { break };
                        let tag = &tagged[1..end];
                        rest = &tagged[end + 1..];
                        for name in ["id", "name"] {
                            let anchor = attr(tag, name);
                            if !anchor.is_empty() {
                                let line = spot(text, from, from).line;
                                map.anchors.push((anchor.to_lowercase(), line));
                            }
                        }
                        let href = attr(tag, "href");
                        if tag.starts_with("a ") && !href.is_empty() {
                            open.push((href.into(), String::new(), from));
                        } else if tag.starts_with("img ") {
                            let alt = attr(tag, "alt");
                            open.iter_mut().for_each(|(_, said, _)| said.push_str(alt));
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
        map
    }

    /// The anchor GitHub gives a heading: its words in lower case with hyphens
    /// for spaces, no punctuation, and a number from the second alike on.
    fn heading(&mut self, title: &str, line: usize) {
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
        self.anchors.push((anchor, line));
    }

    fn line_of(&self, anchor: &str) -> Option<usize> {
        let anchor = anchor.to_lowercase();
        let found = self.anchors.iter().find(|(a, _)| *a == anchor);
        found.map(|(_, line)| *line)
    }
}

/// The bytes `from..to` of `text`, as the line `from` is on and the columns
/// there. What goes on past the line's end is left out.
fn spot(text: &str, from: usize, to: usize) -> Spot {
    let start = text[..from].rfind('\n').map_or(0, |i| i + 1);
    let end = text[from..].find('\n').map_or(text.len(), |i| from + i);
    Spot {
        line: text[..from].matches('\n').count() + 1,
        from: from - start,
        to: to.min(end) - start,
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
    Head(&'static str),
    Gap,
    Link(usize),
    /// The one row there is when there are no links to list.
    Nothing,
}

pub struct Doc {
    repo: String,
    /// The path asked for, which names the screen before the answer is here.
    path: String,
    clone: Option<PathBuf>,
    fetch: Arc<Fetcher>,
    page: ReadmePane,
    map: Map,
    /// The heading the link that opened this named, until it is gone to.
    anchor: Option<String>,
    sel: usize,
    epoch_seen: u64,
    status: String,
}

impl Doc {
    /// The README, which the screen this opens over has already.
    pub fn readme(repo: &str, path: &str, clone: Option<PathBuf>, fetch: Arc<Fetcher>) -> Self {
        let page = ReadmePane::new(repo, clone.clone(), Arc::clone(&fetch));
        Self::with(repo, path, clone, fetch, page, None)
    }

    fn open(&self, path: &str, anchor: Option<String>) -> Self {
        let (clone, fetch) = (self.clone.clone(), Arc::clone(&self.fetch));
        let page = ReadmePane::doc(&self.repo, path, clone.clone(), Arc::clone(&fetch));
        Self::with(&self.repo, path, clone, fetch, page, anchor)
    }

    fn with(
        repo: &str,
        path: &str,
        clone: Option<PathBuf>,
        fetch: Arc<Fetcher>,
        mut page: ReadmePane,
        anchor: Option<String>,
    ) -> Self {
        page.ask();
        let mut me = Self {
            repo: repo.into(),
            path: path.into(),
            clone,
            epoch_seen: fetch.epoch(),
            fetch,
            page,
            map: Map::default(),
            anchor,
            sel: 0,
            status: String::new(),
        };
        me.sync();
        me.sel = me.first();
        me
    }

    fn sync(&mut self) {
        // Never "there is none": something said there is one.
        if !self.page.sync(false) {
            return;
        }
        let on = self.at(self.sel);
        self.map = match &self.page.readme {
            Maybe::Got(Some(Readme { path, text, .. })) => Map::of(&self.repo, path, text),
            _ => Map::default(),
        };
        if self.at(self.sel) != on || matches!(on, At::Nothing) {
            self.sel = self.first();
        }
        if !matches!(self.page.readme, Maybe::Got(_)) {
            return;
        }
        if let Some(anchor) = self.anchor.take() {
            self.go_to(&anchor);
        }
    }

    /// Show the heading `anchor` names, or say why not.
    fn go_to(&mut self, anchor: &str) {
        let named = crate::logs::plain(anchor);
        match self.map.line_of(anchor) {
            None => self.status = format!("no heading here is #{named}"),
            Some(line) => {
                let spot = Spot {
                    line,
                    from: 0,
                    to: 0,
                };
                self.page.show(spot);
            }
        }
    }

    /// The documents first: they are what this screen is for, and a README
    /// often opens with a dozen badges.
    fn layout(&self) -> Vec<At> {
        let mut out = Vec::new();
        let kind = |goes: &Goes| match goes {
            Goes::Doc { .. } => 0,
            Goes::Here(_) => 1,
            Goes::Web(_) => 2,
        };
        for (n, head) in ["documents", "on this page", "in the browser"]
            .into_iter()
            .enumerate()
        {
            let of_it = |(i, l): (usize, &Link)| (kind(&l.goes) == n).then_some(At::Link(i));
            let links: Vec<At> = self
                .map
                .links
                .iter()
                .enumerate()
                .filter_map(of_it)
                .collect();
            if links.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push(At::Gap);
            }
            out.push(At::Head(head));
            out.extend(links);
        }
        if out.is_empty() {
            out.push(At::Nothing);
        }
        out
    }

    fn at(&self, row: usize) -> At {
        self.layout().get(row).copied().unwrap_or(At::Nothing)
    }

    fn first(&self) -> usize {
        let layout = self.layout();
        let first = layout
            .iter()
            .position(|a| matches!(a, At::Link(_) | At::Nothing));
        first.unwrap_or(0)
    }

    fn link(&self, row: usize) -> Option<&Link> {
        match self.at(row) {
            At::Link(i) => self.map.links.get(i),
            _ => None,
        }
    }

    /// What `o` opens for a row: the link itself, or this document.
    fn url(&self, row: usize) -> String {
        let here = on_github(&self.repo, &self.path);
        let (page, anchor) = match self.link(row).map(|l| &l.goes) {
            Some(Goes::Web(url)) => return url.clone(),
            Some(Goes::Doc { path, anchor }) => (on_github(&self.repo, path), anchor.as_ref()),
            Some(Goes::Here(anchor)) => (here, Some(anchor)),
            None => (here, None),
        };
        match anchor {
            Some(a) => format!("{page}#{}", percent(a, b"")),
            None => page,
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
        // scrolled, or one opened at a heading, back to the link.
        if sel == self.sel {
            return;
        }
        self.sel = sel;
        self.status.clear();
        if let Some(spot) = self.link(sel).map(|l| l.spot) {
            self.page.show(spot);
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
        let row = |at| match at {
            At::Gap => Row::spacer(),
            At::Head(head) => {
                let mut r = Row::leaf(format!("{}{head}{}", crate::paint::GRY, crate::paint::OFF));
                r.selectable = false;
                r
            }
            At::Nothing => match &self.page.readme {
                Maybe::Waiting => Row::leaf("asking github\u{2026}"),
                Maybe::Cannot(why) => Row::leaf("could not read the document")
                    .detail(why.clone())
                    .badged("!", idx::RED),
                Maybe::Got(_) => Row::leaf("no links in this document"),
            },
            At::Link(i) => {
                let link = &self.map.links[i];
                let to = match &link.goes {
                    Goes::Doc { path, anchor } => match anchor {
                        Some(a) => format!("{path}#{a}"),
                        None => path.clone(),
                    },
                    Goes::Here(anchor) => format!("#{anchor}"),
                    Goes::Web(url) => url
                        .split_once("://")
                        .map_or(url.as_str(), |(_, rest)| rest)
                        .to_string(),
                };
                let mut r = Row::leaf(link.text.clone()).detail(crate::logs::plain(&to));
                r.depth = 1;
                r
            }
        };
        self.layout().into_iter().map(row).collect()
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

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();
        if let Some(said) = self.page.act(action) {
            self.status = said;
            return Flow::Dirty;
        }
        match action {
            Action::Activate => match self.link(sel).map(|l| l.goes.clone()) {
                Some(Goes::Doc { path, anchor }) => Flow::Push(Box::new(self.open(&path, anchor))),
                Some(Goes::Here(anchor)) => {
                    self.go_to(&anchor);
                    if self.status.is_empty() && !self.page.drawn_by_nvim() {
                        // Text is scrolled by tui-core, which takes no line.
                        self.status = "scroll to it: only a document Neovim draws can jump".into();
                    }
                    Flow::Dirty
                }
                Some(Goes::Web(url)) => {
                    self.status = crate::browse(&url);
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
        let mut items = match self.link(self.sel).map(|l| &l.goes) {
            Some(Goes::Doc { .. }) => vec![key("enter", "opens it"), key("o", "browser")],
            Some(Goes::Here(_)) => vec![key("enter", "goes to it"), key("o", "browser")],
            Some(Goes::Web(_)) => vec![key("enter", "browser")],
            None => vec![key("o", "browser")],
        };
        items.push(key("r", "refresh"));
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
        let said: Vec<&str> = map.links.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(said, ["build", "a b c", "In HTML", "https://example.com"]);
        let spot = map.links[1].spot;
        let line = text.lines().nth(spot.line - 1).unwrap();
        assert_eq!(&line[spot.from..spot.to], "[a **b** `c`][r]");
        assert_eq!(map.links[2].spot.line, 5);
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

    /// The rows and `at` are two readings of one list, in every shape of it.
    #[test]
    fn rows_and_at_agree() {
        let waiting = readme("x").open("docs/a.md", None);
        waiting
            .fetch
            .seed(doc_req(REPO, "docs/b.md"), Got::Failed("HTTP 404".into()));
        let failed = waiting.open("docs/b.md", None);
        let full = readme("# T\n[w](https://example.com) [h](#t) [d](a.md)");
        assert_eq!(full.link(full.sel).unwrap().text, "d", "documents first");
        for mut d in [readme("none"), full, failed, waiting] {
            let rows = d.rows();
            assert_eq!(rows.len(), d.layout().len());
            for (i, row) in rows.iter().enumerate() {
                let on = matches!(d.at(i), At::Link(_) | At::Nothing);
                assert_eq!(row.selectable, on, "{}", row.label);
                if let Some(link) = d.link(i) {
                    assert_eq!(row.label, link.text);
                }
            }
            assert!(rows[d.sel].selectable);
        }
    }

    /// `enter` opens the document in a screen of its own, which asks for it.
    #[test]
    fn a_link_to_a_document_opens_it() {
        let mut d = readme("[d](docs/a.md)");
        d.fetch.seed(
            doc_req(REPO, "docs/a.md"),
            file("docs/a.md", "[up](../README.md)"),
        );
        let Flow::Push(mut next) = d.on_action(Action::Activate, d.sel) else {
            panic!("opened nothing");
        };
        assert!(next.title().ends_with("docs/a.md"));
        assert!(next.rows().iter().any(|r| r.label == "up"));
    }

    #[test]
    fn a_heading_that_is_not_there_is_said() {
        let mut d = readme("[h](#gone)");
        d.on_action(Action::Activate, d.sel);
        assert!(d.status.contains("no heading"), "{}", d.status);
    }
}
