//! A README in a pane: a repository's on About, the profile's on Account.
//!
//! The pane has the README as text (`markdown`) the moment it arrives. Where
//! there is a Neovim that can draw it as github.com does, headings in their
//! sizes and pictures as pictures, that takes the pane over when it is ready,
//! a second later (`nvim`). It is given the clone's own file where that says
//! the same thing, and otherwise GitHub's text with the clone's folder to find
//! pictures in: one edit to a README would else take every picture out of it.
//!
//! Where Neovim draws it the pane has a cursor, shown from the first key the
//! pane takes: `j` and `k` move it, `]` and `[` put it on the next link and the
//! one before, and `enter` on a link goes where the link does. The line over
//! the document says where that is before it is gone to.
//!
//! The README is `/readme`, which finds it whatever it is called and wherever
//! it is kept. It is asked for by the first pane that shows it, so a screen
//! that is built and never looked at does not ask.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use tui_core::{nav::Action, Canvas, Flow, Tick};

use crate::doc::{Doc, Goes, Map};
use crate::gh::{Fetcher, Got, Maybe, Req};
use crate::nvim::{Act, Offers, Reader, Spot};
use crate::paint::{DIM, GRY, OFF, RED};

/// The widest the README is set. A longer line is hard to read, and it is
/// what the reader this hands over to uses as well.
pub const READING: usize = 90;

/// How often a Neovim that is still starting is looked in on.
const STARTING: std::time::Duration = std::time::Duration::from_millis(30);

pub fn readme_req(repo: &str) -> Req {
    Req::Json {
        path: format!("repos/{repo}/readme"),
    }
}

/// Another document of `repo`, by its path from the root.
pub fn doc_req(repo: &str, path: &str) -> Req {
    Req::Json {
        path: format!("repos/{repo}/contents/{}", crate::gh::percent(path, b"/")),
    }
}

/// Whether a file by this name is one GitHub draws as markdown.
pub fn is_markdown(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [".md", ".markdown", ".mdown", ".mkd"]
        .iter()
        .any(|e| name.ends_with(e))
}

/// The README as GitHub keeps it, or another document: the two answers are alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readme {
    pub name: String,
    /// Where it is in the repository: the root, `.github` or `docs`.
    pub path: String,
    pub text: String,
}

impl Readme {
    pub fn parse(v: &serde_json::Value) -> Result<Self, serde_json::Error> {
        use serde::de::Error;
        #[derive(Deserialize)]
        struct File {
            name: String,
            path: String,
            encoding: String,
            content: String,
        }
        let f = File::deserialize(v)?;
        // Over a megabyte, GitHub names the file and sends none of it.
        if f.encoding != "base64" {
            return Err(Error::custom("too large for GitHub to send"));
        }
        let packed: String = f.content.split_whitespace().collect();
        let bytes = STANDARD.decode(packed).map_err(Error::custom)?;
        Ok(Self {
            name: f.name,
            path: f.path,
            text: String::from_utf8_lossy(&bytes).into_owned(),
        })
    }

    fn is_markdown(&self) -> bool {
        is_markdown(&self.name)
    }

    fn lines(&self, cells: usize) -> Vec<String> {
        if self.is_markdown() {
            return crate::markdown::lines(&self.text, cells);
        }
        self.text
            .lines()
            .map(|l| crate::logs::plain(&l.replace('\t', "    ")))
            .collect()
    }

    /// The clone's own copy, when it says the same thing. GitHub's path is an
    /// answer, so one that would leave the clone is not followed.
    pub fn on_disk(&self, clone: &Path) -> Option<PathBuf> {
        let file = self.place(clone)?;
        (std::fs::read(&file).ok()? == self.text.as_bytes()).then_some(file)
    }

    /// The folder of the clone it is kept in, where there is one.
    fn folder(&self, clone: &Path) -> Option<PathBuf> {
        let folder = self.place(clone)?.parent()?.to_path_buf();
        folder.is_dir().then_some(folder)
    }

    /// Where the clone would have it.
    fn place(&self, clone: &Path) -> Option<PathBuf> {
        let inside = Path::new(&self.path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
        inside.then(|| clone.join(&self.path))
    }
}

/// One repository's README, or another document of it, as a pane draws it.
pub struct ReadmePane {
    repo: String,
    req: Req,
    /// The clone of it on this disk, which may have the README too.
    clone: Option<PathBuf>,
    fetch: Arc<Fetcher>,
    /// `Got(None)` is a repository without one.
    pub readme: Maybe<Option<Readme>>,
    pub asked: bool,
    /// The README as drawn, and the width it was drawn for.
    drawn: Option<(usize, Vec<String>)>,
    /// The Neovim drawing it, and whether one was tried for this README.
    reader: Option<Reader>,
    reader_tried: bool,
    /// And whether the pane has been told it is ready.
    reader_ready: bool,
    /// Whether the pane as last drawn is left to that Neovim.
    on_canvas: bool,
    /// What the line over it says can be done.
    offered: Offers,
    /// Where to go in it once Neovim has it drawn.
    spot: Option<Spot>,
    /// What the document links to, and where.
    pub(crate) map: Map,
    /// Where the cursor was when the link under it was last looked for.
    cursor: Option<(usize, usize)>,
    /// The link it is on, as the place it is written: what is marked, and
    /// what `enter` follows.
    on_link: Option<Spot>,
    /// What the line over the document says about the last key.
    said: String,
}

impl ReadmePane {
    pub fn new(repo: &str, clone: Option<PathBuf>, fetch: Arc<Fetcher>) -> Self {
        Self::of(readme_req(repo), repo, clone, fetch)
    }

    /// The document at `path` instead of the README.
    pub fn doc(repo: &str, path: &str, clone: Option<PathBuf>, fetch: Arc<Fetcher>) -> Self {
        Self::of(doc_req(repo, path), repo, clone, fetch)
    }

    fn of(req: Req, repo: &str, clone: Option<PathBuf>, fetch: Arc<Fetcher>) -> Self {
        Self {
            repo: repo.to_string(),
            req,
            clone,
            fetch,
            readme: Maybe::Waiting,
            asked: false,
            drawn: None,
            reader: None,
            reader_tried: false,
            reader_ready: false,
            on_canvas: false,
            offered: Offers::default(),
            spot: None,
            map: Map::default(),
            cursor: None,
            on_link: None,
            said: String::new(),
        }
    }

    /// Ask for it, the first time only.
    pub fn ask(&mut self) {
        if !std::mem::replace(&mut self.asked, true) {
            self.fetch.request(self.req.clone());
        }
    }

    /// Bring `spot` into view, now or when Neovim is ready. Text stays where it
    /// is: tui-core scrolls that, and takes no line from a screen.
    pub fn show(&mut self, spot: Spot) {
        self.spot = Some(spot);
        self.go();
    }

    fn go(&mut self) {
        if let Some(reader) = self.reader.as_mut().filter(|r| r.ready()) {
            if let Some(spot) = self.spot.take() {
                reader.show(spot);
            }
        }
    }

    /// Whether the pane as last drawn is Neovim's.
    pub fn drawn_by_nvim(&self) -> bool {
        self.on_canvas
    }

    /// Show the heading `anchor` names, or answer why not.
    pub fn go_to(&mut self, anchor: &str) -> Result<(), String> {
        let line = self.map.line_of(anchor);
        let line =
            line.ok_or_else(|| format!("no heading here is #{}", crate::logs::plain(anchor)))?;
        self.show(Spot::heading(line));
        Ok(())
    }

    /// A key pressed with the keys in the pane. `None` when it is not the
    /// document's: no Neovim is drawing it, or the key is another's.
    ///
    /// `enter` follows the link the cursor is on, and is nobody's where it is
    /// on none: tui-core then gives the pane the whole window, as before.
    pub fn on_pane(&mut self, action: Action) -> Option<Flow> {
        let reader = self.reader.as_mut().filter(|_| self.on_canvas)?;
        // A picture has the whole pane, and the document is under it.
        if reader.offers().full() {
            return None;
        }
        reader.point();
        self.said.clear();
        match action {
            Action::Key(key @ (']' | '[')) => {
                let after = key == ']';
                // Before any answer about the cursor, it is at the top of what is in view.
                let from = reader.cursor().or(reader.top().map(|line| (line, 0)));
                match from.and_then(|at| self.map.beside(at, after)) {
                    Some(spot) => reader.show(spot),
                    None if !self.map.has_links() => self.said = "no links in this document".into(),
                    None if after => self.said = "no link after this one".into(),
                    None => self.said = "no link before this one".into(),
                }
                Some(Flow::Dirty)
            }
            Action::Activate => {
                let on = self.on_link?;
                let (goes, _) = self.map.at((on.line, on.from))?;
                Some(self.follow(goes.clone()))
            }
            _ => None,
        }
    }

    /// Go where a link does: another document of the repository in a screen of
    /// its own, a heading of this one, or a browser.
    fn follow(&mut self, goes: Goes) -> Flow {
        match goes {
            Goes::Doc { path, anchor } => {
                let (clone, fetch) = (self.clone.clone(), Arc::clone(&self.fetch));
                let doc = Doc::linked(&self.repo, &path, anchor, clone, fetch);
                return Flow::Push(Box::new(doc));
            }
            Goes::Here(anchor) => self.said = self.go_to(&anchor).err().unwrap_or_default(),
            Goes::Web(url) => self.said = crate::browse(&url),
        }
        Flow::Dirty
    }

    /// Do what `action` does to a picture or a wide block in view: `p`, `f`, `H` or `L`.
    /// Answers what to say, which is nothing when it was done, or `None` when the key is not
    /// this pane's: another one, or no Neovim to do it.
    pub fn act(&mut self, action: Action) -> Option<String> {
        // `l` from the list is on its way into the pane: the cursor is shown there.
        if action == Action::Open {
            if let Some(reader) = self.reader.as_mut().filter(|_| self.on_canvas) {
                reader.point();
            }
            return None;
        }
        let (act, none) = match action {
            Action::Key('p') => (Act::Play, "no video or GIF in view"),
            Action::Key('f') => (Act::Full, "no picture in view"),
            Action::Key('H') => (Act::Left, "nothing in view goes on sideways"),
            Action::Key('L') => (Act::Right, "nothing in view goes on sideways"),
            _ => return None,
        };
        let reader = self.reader.as_mut().filter(|_| self.on_canvas)?;
        if !reader.offers().has(act) {
            return Some(none.into());
        }
        reader.act(act);
        Some(String::new())
    }

    /// Read what has landed, and answer whether it is something else than
    /// before. A 404 is "no README" only while `readable`:
    /// GitHub answers the same for a repository that cannot be read.
    pub fn sync(&mut self, readable: bool) -> bool {
        let readme = match self.fetch.get(&self.req) {
            Some(Got::Failed(why)) if why.contains("HTTP 404") && readable => Maybe::Got(None),
            got => Maybe::of(got, |v| Readme::parse(v).map(Some)),
        };
        if readme == self.readme {
            return false;
        }
        self.readme = readme;
        self.map = match &self.readme {
            Maybe::Got(Some(r)) if r.is_markdown() => Map::of(&self.repo, &r.path, &r.text),
            _ => Map::default(),
        };
        (self.cursor, self.on_link) = (None, None);
        self.said.clear();
        self.drawn = None;
        self.reader = None;
        self.reader_tried = false;
        self.reader_ready = false;
        self.on_canvas = false;
        true
    }

    pub fn refresh(&self) {
        if self.asked {
            self.fetch.refresh(self.req.clone());
        }
    }

    /// Called at the start of every pane, so a pane that does not draw the
    /// README does not leave the Neovim on the screen.
    pub fn leave(&mut self) {
        self.on_canvas = false;
    }

    /// The README, under its name. Asks for it the first time. `absent` is
    /// what to say when there is none.
    pub fn draw(&mut self, cols: u16, rows: u16, absent: &[String], lines: &mut Vec<String>) {
        self.ask();
        let wide = (cols as usize).saturating_sub(2);
        let name = match &self.readme {
            Maybe::Got(Some(r)) => crate::logs::plain(&r.path),
            _ => "README".into(),
        };
        let head = lines.len();
        lines.push(format!("{GRY}{name}{OFF}"));
        lines.push(crate::paint::rule(cols));
        // The two lines above stay, and a column at the edge is left blank.
        let size = (cols.saturating_sub(1), rows.saturating_sub(2));
        if let Some(reader) = &mut self.reader {
            reader.resize(size);
        } else if !std::mem::replace(&mut self.reader_tried, true) {
            self.reader = self
                .file()
                .and_then(|(f, beside)| Reader::open(f, beside, size));
        }
        self.on_canvas = self.reader.as_ref().is_some_and(Reader::ready);
        if self.on_canvas {
            self.offered = self.reader.as_ref().map(Reader::offers).unwrap_or_default();
            let goes = self.on_link.and_then(|on| self.map.at((on.line, on.from)));
            let goes = goes.map(|(goes, _)| goes);
            let said = match self.said.is_empty() {
                true => hint(self.offered, goes, self.map.has_links()),
                false => format!("  {}", crate::logs::plain(&self.said)),
            };
            lines[head].push_str(&said);
            return;
        }
        match &self.readme {
            Maybe::Waiting => lines.push(format!("{DIM}asking github\u{2026}{OFF}")),
            Maybe::Got(None) => lines.extend(absent.iter().map(|l| format!("{DIM}{l}{OFF}"))),
            Maybe::Cannot(why) => {
                lines.extend(
                    crate::about::wrap(why, wide)
                        .into_iter()
                        .map(|l| format!("{RED}{l}{OFF}")),
                );
                lines.push(String::new());
                lines.push(format!("{DIM}r asks again.{OFF}"));
            }
            Maybe::Got(Some(r)) => {
                let cells = wide.min(READING);
                if self.drawn.as_ref().is_none_or(|(w, _)| *w != cells) {
                    self.drawn = Some((cells, r.lines(cells)));
                }
                if let Some((_, drawn)) = &self.drawn {
                    lines.extend(drawn.iter().cloned());
                }
            }
        }
    }

    /// The README as a file for Neovim to open, if it is markdown, and the
    /// folder its pictures are in when that is another.
    fn file(&self) -> Option<(PathBuf, Option<PathBuf>)> {
        let Maybe::Got(Some(readme)) = &self.readme else {
            return None;
        };
        // A test opens no Neovim, so it leaves no file for one either.
        if cfg!(test) || !readme.is_markdown() {
            return None;
        }
        let clone = self.clone.as_deref();
        let local = clone.and_then(|c| readme.on_disk(c)).map(|f| (f, None));
        local.or_else(|| {
            // Numbered: two screens can have the same document open, and the one
            // that closes removes its file.
            static OPENED: AtomicU32 = AtomicU32::new(0);
            let n = OPENED.fetch_add(1, Ordering::Relaxed);
            let name = format!("{}-{n}-readme.md", self.repo.replace('/', "-"));
            let copy = crate::runs::temp(&name, &readme.text)?;
            Some((copy, clone.and_then(|c| readme.folder(c))))
        })
    }

    /// Open the README beside its headings (`doc`), or say why not.
    /// `absent` is said when there is no README.
    pub fn view(&self, absent: &str) -> Result<Box<dyn tui_core::Screen>, String> {
        let readme = match &self.readme {
            Maybe::Got(Some(r)) => r,
            Maybe::Got(None) => return Err(absent.into()),
            Maybe::Waiting => return Err("the README is not here yet".into()),
            Maybe::Cannot(why) => return Err(why.clone()),
        };
        Ok(Box::new(crate::doc::Doc::readme(
            &self.repo,
            &readme.path,
            self.clone.clone(),
            Arc::clone(&self.fetch),
        )))
    }

    pub fn canvas(&mut self) -> Option<&mut dyn Canvas> {
        self.reader
            .as_mut()
            .filter(|_| self.on_canvas)
            .and_then(Reader::canvas)
    }

    /// What the Neovim needs of the loop, if anything: a redraw when it has
    /// gone or become ready, or a look again soon while it starts.
    pub fn tick(&mut self) -> Option<Tick> {
        let reader = self.reader.as_mut()?;
        // On the screen, what it draws is read by whoever draws it, and
        // reading it here would leave the loop asleep with it in hand.
        let gone = if self.on_canvas {
            reader.gone()
        } else {
            !reader.alive()
        };
        if gone {
            self.reader = None;
            return Some(Tick::Changed);
        }
        if !self.on_canvas && !self.reader_ready {
            if reader.ready() {
                self.reader_ready = true;
                self.go();
                return Some(Tick::Changed);
            }
            return Some(Tick::Wake(STARTING));
        }
        if self.on_canvas {
            let cursor = reader.cursor();
            if cursor != self.cursor {
                self.cursor = cursor;
                let on = cursor.and_then(|at| self.map.at(at)).map(|(_, spot)| spot);
                if on != self.on_link {
                    self.on_link = on;
                    reader.mark(on);
                    return Some(Tick::Changed);
                }
            }
            if reader.offers() != self.offered {
                return Some(Tick::Changed);
            }
            // The answer is read by whoever draws, after this was asked.
            if reader.asking() || reader.moving() {
                return Some(Tick::Wake(STARTING));
            }
        }
        None
    }
}

/// What the keys do here, after the document's name: where `enter` goes when the cursor is
/// on a link, then the keys there is something in view for. Here and not in the footer,
/// which is tui-core's own while the pane has the focus.
///
/// Where a link goes is said before it is gone to, and whole: it is a stranger's, and
/// `enter` on one that leaves github.com opens a browser.
fn hint(offers: Offers, goes: Option<&Goes>, has_links: bool) -> String {
    let (full, sideways) = if offers.full() {
        ("back", "other pictures")
    } else {
        ("full screen", "sideways")
    };
    let enter = goes.filter(|_| !offers.full()).map(|goes| match goes {
        Goes::Doc { path, anchor } => match anchor {
            Some(a) => format!("opens {path}#{a}"),
            None => format!("opens {path}"),
        },
        Goes::Here(anchor) => format!("goes to #{anchor}"),
        Goes::Web(url) => format!("browser {url}"),
    });
    let enter = enter.map(|does| format!("  enter {DIM}{}{OFF}", crate::logs::plain(&does)));
    let links = (has_links && !offers.full()).then(|| format!("  ] [ {DIM}links{OFF}"));
    let acts = [
        (Act::Play, "p", "play/pause"),
        (Act::Full, "f", full),
        (Act::Left, "H L", sideways),
    ]
    .into_iter()
    .filter(|(act, ..)| offers.has(*act))
    .map(|(_, key, does)| format!("  {key} {DIM}{does}{OFF}"));
    enter.into_iter().chain(links).chain(acts).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text has no picture to act on, so the keys are left for whoever else has a use.
    #[test]
    fn the_picture_keys_are_neovims_panes_only() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        let mut pane = ReadmePane::new("sam-dev/lighthouse", None, fetch);
        for key in ['p', 'f', 'H', 'L', 'x'] {
            assert_eq!(pane.act(Action::Key(key)), None);
        }
        assert_eq!(hint(Offers::default(), None, false), "");
        // And so are the cursor's: `enter` stays tui-core's, which widens the pane.
        for action in [Action::Activate, Action::Key(']'), Action::Key('[')] {
            assert!(pane.on_pane(action).is_none());
        }
    }

    /// Where `enter` goes is on the line over the document before it is pressed, all of
    /// it, and with nothing in it that could draw.
    #[test]
    fn the_line_over_the_document_says_where_enter_goes() {
        let said = |goes: Goes| crate::paint::unstyled(&hint(Offers::default(), Some(&goes), true));
        let doc = Goes::Doc {
            path: "docs/wiring.md".into(),
            anchor: Some("fuses".into()),
        };
        assert_eq!(said(doc), "  enter opens docs/wiring.md#fuses  ] [ links");
        assert_eq!(
            said(Goes::Here("usage".into())),
            "  enter goes to #usage  ] [ links"
        );
        let web = said(Goes::Web("https://example.com/a\x1b[2Jb".into()));
        assert_eq!(web, "  enter browser https://example.com/ab  ] [ links");
        let none = crate::paint::unstyled(&hint(Offers::default(), None, true));
        assert_eq!(none, "  ] [ links");
    }

    /// What `enter` does on a link, wherever the cursor found it: a document of the
    /// repository opens in a screen of its own, which asks for it, and a heading that
    /// is not there is said.
    #[test]
    fn a_link_is_followed_to_where_it_goes() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let repo = "sam-dev/lighthouse";
        let fetch = Arc::new(Fetcher::new(repo));
        let file = |path: &str, text: &str| {
            Got::Json(Arc::new(serde_json::json!({
                "name": path, "path": path, "encoding": "base64",
                "content": STANDARD.encode(text),
            })))
        };
        fetch.seed(
            readme_req(repo),
            file("README.md", "# Top\n\n[d](docs/a.md)\n"),
        );
        fetch.seed(doc_req(repo, "docs/a.md"), file("docs/a.md", "# Wiring\n"));
        let mut pane = ReadmePane::new(repo, None, Arc::clone(&fetch));
        pane.sync(true);
        let (goes, _) = pane.map.at((3, 1)).expect("a link on the third line");
        let Flow::Push(mut next) = pane.follow(goes.clone()) else {
            panic!("opened nothing");
        };
        assert!(next.title().ends_with("docs/a.md"));
        assert_eq!(next.rows()[0].label, "Wiring");

        assert!(matches!(pane.follow(Goes::Here("top".into())), Flow::Dirty));
        assert_eq!(pane.said, "");
        pane.follow(Goes::Here("gone".into()));
        assert!(pane.said.contains("no heading"), "{}", pane.said);
    }

    #[test]
    fn a_readme_too_large_to_send_says_so() {
        let v = serde_json::json!({"name":"README.md","path":"README.md","encoding":"none","content":""});
        assert!(Readme::parse(&v)
            .unwrap_err()
            .to_string()
            .contains("too large"));
    }

    /// The clone's file is opened only when it says the same thing, and only
    /// from inside the clone.
    #[test]
    fn the_clones_readme_is_used_when_it_matches() {
        let dir = std::env::temp_dir().join(format!("github-readme-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("clone")).unwrap();
        std::fs::write(dir.join("clone/README.md"), "same").unwrap();
        std::fs::write(dir.join("outside.md"), "same").unwrap();
        let readme = |path: &str, text: &str| Readme {
            name: "README.md".into(),
            path: path.into(),
            text: text.into(),
        };
        let clone = dir.join("clone");
        assert_eq!(
            readme("README.md", "same").on_disk(&clone),
            Some(clone.join("README.md"))
        );
        assert_eq!(readme("README.md", "newer").on_disk(&clone), None);
        assert_eq!(readme("../outside.md", "same").on_disk(&clone), None);
        // The pictures are found from the clone whatever the text says.
        assert_eq!(
            readme("README.md", "newer").folder(&clone),
            Some(clone.clone())
        );
        assert_eq!(readme("docs/README.md", "x").folder(&clone), None);
        assert_eq!(readme("../outside.md", "same").folder(&clone), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
