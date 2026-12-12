//! A README in a pane: a repository's on About, the profile's on Account.
//!
//! The pane has the README as text (`markdown`) the moment it arrives. Where
//! there is a Neovim that can draw it as github.com does, headings in their
//! sizes and pictures as pictures, that takes the pane over when it is ready,
//! a second later (`nvim`). It is given the clone's own file where that says
//! the same thing, so a picture kept beside it can be drawn.
//!
//! The README is `/readme`, which finds it whatever it is called and wherever
//! it is kept. It is asked for by the first pane that shows it, so a screen
//! that is built and never looked at does not ask.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use tui_core::{Canvas, Tick};

use crate::gh::{Fetcher, Got, Maybe, Req};
use crate::nvim::Reader;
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

/// The README as GitHub keeps it.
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
        let name = self.name.to_ascii_lowercase();
        [".md", ".markdown", ".mdown", ".mkd"]
            .iter()
            .any(|e| name.ends_with(e))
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
        let inside = Path::new(&self.path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
        let file = clone.join(&self.path);
        (inside && std::fs::read(&file).ok()? == self.text.as_bytes()).then_some(file)
    }
}

/// One repository's README, as a pane draws it.
pub struct ReadmePane {
    repo: String,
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
}

impl ReadmePane {
    pub fn new(repo: &str, clone: Option<PathBuf>, fetch: Arc<Fetcher>) -> Self {
        Self {
            repo: repo.to_string(),
            clone,
            fetch,
            readme: Maybe::Waiting,
            asked: false,
            drawn: None,
            reader: None,
            reader_tried: false,
            reader_ready: false,
            on_canvas: false,
        }
    }

    /// Read what has landed. A 404 is "no README" only while `readable`:
    /// GitHub answers the same for a repository that cannot be read.
    pub fn sync(&mut self, readable: bool) {
        let readme = match self.fetch.get(&readme_req(&self.repo)) {
            Some(Got::Failed(why)) if why.contains("HTTP 404") && readable => Maybe::Got(None),
            got => Maybe::of(got, |v| Readme::parse(v).map(Some)),
        };
        if readme != self.readme {
            self.readme = readme;
            self.drawn = None;
            self.reader = None;
            self.reader_tried = false;
            self.reader_ready = false;
            self.on_canvas = false;
        }
    }

    pub fn refresh(&self) {
        if self.asked {
            self.fetch.refresh(readme_req(&self.repo));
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
        if !self.asked {
            self.asked = true;
            self.fetch.request(readme_req(&self.repo));
        }
        let wide = (cols as usize).saturating_sub(2);
        let name = match &self.readme {
            Maybe::Got(Some(r)) => crate::logs::plain(&r.path),
            _ => "README".into(),
        };
        lines.push(format!("{GRY}{name}{OFF}"));
        lines.push(crate::paint::rule(cols));
        // The two lines above stay, and a column at the edge is left blank.
        let size = (cols.saturating_sub(1), rows.saturating_sub(2));
        if let Some(reader) = &mut self.reader {
            reader.resize(size);
        } else if !std::mem::replace(&mut self.reader_tried, true) {
            self.reader = self.file().and_then(|f| Reader::open(f, size));
        }
        self.on_canvas = self.reader.as_ref().is_some_and(Reader::ready);
        if self.on_canvas {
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

    /// The README as a file for Neovim to open, if it is markdown.
    fn file(&self) -> Option<PathBuf> {
        let Maybe::Got(Some(readme)) = &self.readme else {
            return None;
        };
        // A test opens no Neovim, so it leaves no file for one either.
        if cfg!(test) || !readme.is_markdown() {
            return None;
        }
        let local = self.clone.as_deref().and_then(|c| readme.on_disk(c));
        local.or_else(|| {
            let name = format!("{}-readme.md", self.repo.replace('/', "-"));
            crate::runs::temp(&name, &readme.text)
        })
    }

    /// What `v` runs, or why it runs nothing. `absent` is said when there is
    /// no README.
    pub fn read(&self, absent: &str) -> Result<Vec<String>, String> {
        let readme = match &self.readme {
            Maybe::Got(Some(r)) => r,
            Maybe::Got(None) => return Err(absent.into()),
            Maybe::Waiting => return Err("the README is not here yet".into()),
            Maybe::Cannot(why) => return Err(why.clone()),
        };
        // Only with the pane's Neovim ready is it known that there is one.
        if self.reader.as_ref().is_some_and(Reader::ready) {
            if let Some(argv) = self.file().and_then(|f| crate::nvim::full_screen(&f)) {
                return Ok(argv);
            }
        }
        let name = format!("{}-readme", self.repo.replace('/', "-"));
        crate::runs::pager(&name, &readme.lines(READING).join("\n"))
            .ok_or_else(|| "could not write the README to a file".to_string())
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
                return Some(Tick::Changed);
            }
            return Some(Tick::Wake(STARTING));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
