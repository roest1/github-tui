//! A README in a pane: a repository's on About, the profile's on Account.
//!
//! The pane has the README as text (`markdown`) the moment it arrives. Where
//! there is a Neovim that can draw it as github.com does, headings in their
//! sizes and pictures as pictures, that takes the pane over when it is ready,
//! a second later (`nvim`). It is given the clone's own file where that says
//! the same thing, and otherwise GitHub's text with the clone's folder to find
//! pictures in: one edit to a README would else take every picture out of it.
//!
//! Where Neovim draws it the row the keys are on is shaded, from the first key
//! the pane takes. `j` and `k` go to the next row and the one before, `l` and
//! `h` along the links on it, and `enter` goes where the marked one does. The
//! line over the document says where that is before it is gone to.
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
use crate::nvim::{Act, At, Offers, Reader, Shown, Spot};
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
    /// The line to go to in it once Neovim has it drawn.
    line: Option<usize>,
    /// What the document links to, and where.
    pub(crate) map: Map,
    /// The row the keys were on when its links were last looked for.
    place: Option<At>,
    /// The links on that row, where each shows when that is not where it is written, and
    /// which of them is marked: `enter` opens it.
    links: Vec<(Spot, Option<Shown>)>,
    nth: usize,
    /// Whether the last key was a `y`: another copies the code block.
    yanking: bool,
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
            line: None,
            map: Map::default(),
            place: None,
            links: Vec::new(),
            nth: 0,
            yanking: false,
            said: String::new(),
        }
    }

    /// Ask for it, the first time only.
    pub fn ask(&mut self) {
        if !std::mem::replace(&mut self.asked, true) {
            self.fetch.request(self.req.clone());
        }
    }

    /// Bring `line`, from 1, to the top, now or when Neovim is ready. Text stays
    /// where it is: tui-core scrolls that, and takes no line from a screen.
    pub fn show(&mut self, line: usize) {
        self.line = Some(line);
        self.go();
    }

    fn go(&mut self) {
        if let Some(reader) = self.reader.as_mut().filter(|r| r.ready()) {
            if let Some(line) = self.line.take() {
                reader.show(line);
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
        self.show(line);
        Ok(())
    }

    /// A key pressed with the keys in the pane. `None` when it is not the
    /// document's: no Neovim is drawing it, or the key is another's.
    ///
    /// `l` and `h` go along the links of the row, and `h` from the first of them,
    /// or from a row without one, is tui-core's, which goes back to the list.
    /// `enter` opens the marked link, and is tui-core's too where there is none:
    /// it then gives the pane the whole window.
    pub fn on_pane(&mut self, action: Action) -> Option<Flow> {
        let reader = self.reader.as_mut().filter(|_| self.on_canvas)?;
        // A picture has the whole pane, and the document is under it.
        if reader.offers().full() {
            return None;
        }
        self.said.clear();
        reader.shade(true);
        if !matches!(
            action,
            Action::Open | Action::Close | Action::Activate | Action::Key('y')
        ) {
            self.yanking = false;
            return None;
        }
        // Typed right after a `j`, this is about the row that goes to. Not acting on it at
        // all is better than opening a link of the row before.
        if !reader.arrived() {
            return Some(Flow::Dirty);
        }
        self.look();
        let yanked = std::mem::take(&mut self.yanking);
        let reader = self.reader.as_mut()?;
        match action {
            Action::Open | Action::Close => {
                let Some(nth) = beside(self.nth, self.links.len(), action == Action::Open) else {
                    // The shade is where the keys are, and they are going to the list.
                    reader.shade(false);
                    reader.mark(None, None);
                    self.place = None;
                    return None;
                };
                if nth != self.nth {
                    self.nth = nth;
                    let (spot, shown) = self.links.get(nth).cloned().unzip();
                    reader.mark(spot, shown.flatten());
                }
                Some(Flow::Dirty)
            }
            Action::Activate => {
                let goes = self.map.goes(self.links.get(self.nth)?.0)?;
                Some(self.follow(goes.clone()))
            }
            Action::Key('y') => {
                self.yanking = !yanked;
                if yanked {
                    self.said = match self.code() {
                        Some(code) => {
                            crate::to_clipboard(code);
                            "copied the code block".into()
                        }
                        None => "no code block on this row".into(),
                    };
                }
                Some(Flow::Dirty)
            }
            _ => None,
        }
    }

    /// The code block the row is in.
    fn code(&self) -> Option<&str> {
        self.place.as_ref().and_then(|at| self.map.code(at))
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

    /// Do what `action` does to a picture or a wide block in view: `p`, `f`, `zh` or `zl`.
    /// Answers what to say, which is nothing when it was done, or `None` when the key is not
    /// this pane's: another one, or no Neovim to do it.
    pub fn act(&mut self, action: Action) -> Option<String> {
        // `l` from the list is on its way into the pane: its row is shaded there.
        if action == Action::Open {
            if let Some(reader) = self.reader.as_mut().filter(|_| self.on_canvas) {
                reader.shade(true);
            }
            return None;
        }
        let (act, none) = match action {
            Action::Key('p') => (Act::Play, "no video or GIF in view"),
            Action::Key('f') => (Act::Full, "no picture in view"),
            Action::ScrollLeft => (Act::Left, "nothing in view goes on sideways"),
            Action::ScrollRight => (Act::Right, "nothing in view goes on sideways"),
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
        (self.place, self.nth) = (None, 0);
        self.links.clear();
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
            let marked = self.links.get(self.nth).filter(|_| self.place.is_some());
            let goes = marked.and_then(|(spot, _)| self.map.goes(*spot));
            let goes = goes.map(|goes| (goes, self.nth + 1, self.links.len()));
            let said = match self.said.is_empty() {
                true => hint(self.offered, goes, self.code().is_some()),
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

    /// Find the links of the row the keys are on, when it is another row than before, and
    /// mark the first. Answers whether there is a change to show.
    fn look(&mut self) -> bool {
        let Some(reader) = &mut self.reader else {
            return false;
        };
        let place = reader.place().filter(|_| reader.shaded());
        if place == self.place.as_ref() {
            return false;
        }
        let place = place.cloned();
        let links = place.as_ref().map(|at| self.map.shown(at));
        let had = std::mem::replace(&mut self.links, links.unwrap_or_default());
        let coded = self.code().is_some();
        // A row just come to has no `y` pressed on it yet.
        (self.place, self.nth, self.yanking) = (place, 0, false);
        // What was said is about the row before, and `yy copy` about this one.
        let said = !std::mem::take(&mut self.said).is_empty();
        let code = self.code().is_some();
        let changed = said || coded != code;
        if let Some(reader) = &mut self.reader {
            reader.copies(code);
        }
        if had.is_empty() && self.links.is_empty() {
            return changed;
        }
        let (spot, shown) = self.links.first().cloned().unzip();
        if let Some(reader) = &mut self.reader {
            reader.mark(spot, shown.flatten());
        }
        true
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
            if self.look() {
                return Some(Tick::Changed);
            }
            let reader = self.reader.as_ref()?;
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

/// The link `l` goes to from the `nth` of a row's `of`, or `h` when not `on`. The last
/// stays: `l` leads nowhere from a pane. `None` is `h` leaving it, from the first link or
/// a row without one.
fn beside(nth: usize, of: usize, on: bool) -> Option<usize> {
    match on {
        true => Some((nth + 1).min(of.saturating_sub(1))),
        false => nth.checked_sub(1),
    }
}

/// What the keys do here, after the document's name: where `enter` goes when a link is
/// marked, which of the row's it is, then the keys there is something in view for. Here and
/// not in the footer, which is tui-core's own while the pane has the focus.
///
/// Where a link goes is said before it is gone to, and whole: it is a stranger's, and
/// `enter` on one that leaves github.com opens a browser.
fn hint(offers: Offers, link: Option<(&Goes, usize, usize)>, code: bool) -> String {
    let (full, sideways) = if offers.full() {
        ("back", "other pictures")
    } else {
        ("full screen", "sideways")
    };
    let link = link.filter(|_| !offers.full());
    let enter = link.map(|(goes, ..)| match goes {
        Goes::Doc { path, anchor } => match anchor {
            Some(a) => format!("opens {path}#{a}"),
            None => format!("opens {path}"),
        },
        Goes::Here(anchor) => format!("goes to #{anchor}"),
        Goes::Web(url) => format!("browser {url}"),
    });
    let enter = enter.map(|does| format!("  enter {DIM}{}{OFF}", crate::logs::plain(&does)));
    let several = link.filter(|(_, _, of)| *of > 1);
    let links = several.map(|(_, nth, of)| format!("  h l {DIM}link {nth} of {of}{OFF}"));
    let acts = [
        (Act::Play, "p", "play/pause"),
        (Act::Full, "f", full),
        (Act::Left, "zh zl", sideways),
    ]
    .into_iter()
    .filter(|(act, ..)| offers.has(*act))
    .map(|(_, key, does)| format!("  {key} {DIM}{does}{OFF}"));
    let copy = (code && !offers.full()).then(|| format!("  yy {DIM}copy{OFF}"));
    let row = enter.into_iter().chain(links).chain(copy);
    row.chain(acts).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nvim::Place;

    /// Text has no picture to act on, so the keys are left for whoever else has a use.
    #[test]
    fn the_picture_keys_are_neovims_panes_only() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        let mut pane = ReadmePane::new("sam-dev/lighthouse", None, fetch);
        for action in [
            Action::Key('p'),
            Action::Key('f'),
            Action::ScrollLeft,
            Action::ScrollRight,
            Action::Key('x'),
        ] {
            assert_eq!(pane.act(action), None);
        }
        assert_eq!(hint(Offers::default(), None, false), "");
        // And so are the links': `enter` widens the pane and `h` leaves it, as in any.
        for action in [Action::Activate, Action::Open, Action::Close] {
            assert!(pane.on_pane(action).is_none());
        }
    }

    /// Keys typed faster than Neovim answers are about the row it is going to: after `jj`
    /// an `l` goes along the third line's links, where the first one's are the ones known.
    #[test]
    fn a_key_after_a_move_waits_for_its_row() {
        let text = "[a](a.md) [b](b.md)\n\n[c](c.md) [d](d.md)\n";
        let row = |line, to| Place { line, from: 0, to };
        let pane = |late| {
            let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
            let mut pane = ReadmePane::new("sam-dev/lighthouse", None, fetch);
            pane.map = Map::of("sam-dev/lighthouse", "README.md", text);
            let rows = vec![row(1, 18), row(2, 0), row(3, 18)];
            pane.reader = Some(crate::nvim::stand_in(rows, late));
            pane.on_canvas = true;
            pane
        };
        let goes = |pane: &ReadmePane| {
            let link = pane.links.get(pane.nth);
            let link = link.and_then(|(spot, _)| pane.map.goes(*spot));
            link.cloned()
        };
        let to = |path: &str| {
            let (path, anchor) = (path.into(), None);
            Some(Goes::Doc { path, anchor })
        };
        let down = |pane: &mut ReadmePane| {
            let reader = pane.reader.as_mut().and_then(Reader::canvas);
            reader.expect("a canvas").scroll(Action::Down);
        };

        let late = std::time::Duration::from_millis(20);
        let mut quick = pane(late);
        quick.act(Action::Open);
        assert!(quick.on_pane(Action::Open).is_some());
        assert_eq!(goes(&quick), to("b.md"));
        down(&mut quick);
        // Told apart from the first, or the two are one move.
        assert!(quick.on_pane(Action::Close).is_none(), "no link to go to");
        down(&mut quick);
        assert!(quick.on_pane(Action::Open).is_some());
        assert_eq!(goes(&quick), to("d.md"));

        // One that does not answer: the key does nothing, rather than open the wrong link.
        let mut stuck = pane(std::time::Duration::from_secs(5));
        stuck.act(Action::Open);
        assert!(matches!(stuck.on_pane(Action::Activate), Some(Flow::Dirty)));
        assert_eq!(goes(&stuck), None);
    }

    /// Two `y`s on a row of a code block copy it, and the pane says so until the next key.
    #[test]
    fn yy_copies_the_code_block_the_row_is_in() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        let mut pane = ReadmePane::new("sam-dev/lighthouse", None, fetch);
        pane.map = Map::of("sam-dev/lighthouse", "README.md", "a\n\n```\nb\n```\n");
        let row = |line| Place {
            line,
            from: 0,
            to: 0,
        };
        let rows = vec![row(1), row(4)];
        pane.reader = Some(crate::nvim::stand_in(rows, std::time::Duration::ZERO));
        pane.on_canvas = true;
        let y = |pane: &mut ReadmePane| {
            assert!(matches!(pane.on_pane(Action::Key('y')), Some(Flow::Dirty)));
            pane.said.clone()
        };
        assert_eq!(y(&mut pane), "");
        assert_eq!(y(&mut pane), "no code block on this row");
        assert_eq!(y(&mut pane), "", "a third is a first");
        let reader = pane.reader.as_mut().and_then(Reader::canvas);
        reader.expect("a canvas").scroll(Action::Down);
        assert_eq!(y(&mut pane), "", "on another row it is a first too");
        assert_eq!(y(&mut pane), "copied the code block");
        assert_eq!(
            hint(Offers::default(), None, true),
            format!("  yy {DIM}copy{OFF}")
        );
    }

    /// `h` leaves from the first link and from a row without any, and `l` never does.
    #[test]
    fn h_and_l_go_along_the_links_of_a_row() {
        assert_eq!(beside(0, 3, true), Some(1));
        assert_eq!(beside(2, 3, true), Some(2), "the last stays");
        assert_eq!(beside(0, 0, true), Some(0), "nowhere to go");
        assert_eq!(beside(2, 3, false), Some(1));
        assert_eq!(beside(0, 3, false), None);
        assert_eq!(beside(0, 0, false), None);
    }

    /// Where `enter` goes is on the line over the document before it is pressed, all of
    /// it, and with nothing in it that could draw.
    #[test]
    fn the_line_over_the_document_says_where_enter_goes() {
        let said = |goes: Goes, nth, of| {
            crate::paint::unstyled(&hint(Offers::default(), Some((&goes, nth, of)), false))
        };
        let doc = Goes::Doc {
            path: "docs/wiring.md".into(),
            anchor: Some("fuses".into()),
        };
        assert_eq!(
            said(doc, 2, 3),
            "  enter opens docs/wiring.md#fuses  h l link 2 of 3"
        );
        assert_eq!(
            said(Goes::Here("usage".into()), 1, 1),
            "  enter goes to #usage"
        );
        let web = Goes::Web("https://example.com/a\x1b[2Jb".into());
        assert_eq!(said(web, 1, 1), "  enter browser https://example.com/ab");
    }

    /// What `enter` does on a link, whichever row it is on: a document of the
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
        let row = Place {
            line: 3,
            from: 0,
            to: 14,
        };
        let link = pane.map.on(row)[0];
        let goes = pane.map.goes(link).expect("a link on the third line");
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
