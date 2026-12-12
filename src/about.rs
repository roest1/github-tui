//! About: what a repository says about itself, beside its README.
//!
//! github.com's front page of a repository, turned around: the right-hand
//! column (description, license, the counts, topics, languages, contributors)
//! is the list, and the README is the pane. Riley picked this over the
//! list-and-details screen before it on 2026-12-11, because the pane repeated
//! the row and was otherwise empty. Everything is in view without moving: the
//! whole description, every topic on a line or two, the language bar.
//!
//! The pane shows the README on every row but two kinds: the languages show
//! their sizes, and a contributor shows who they are.
//!
//! ## One GraphQL call, plus two REST ones
//!
//! Everything but the contributors and the README comes from a single `gh api graphql`, and
//! that is not only fewer round trips: REST's `/languages` hands back bytes per
//! language with no colours, and the colours ARE the bar. GraphQL carries
//! linguist's colour on each language node, so the bar here is painted with
//! what github.com paints it with, lightened where that would vanish on a dark
//! terminal (`on_dark`: Lua is navy). GraphQL has no contributors field,
//! so those are `/contributors` — and that list counts commit authors GitHub
//! can match to an account, so github.com's sidebar can name more than it
//! does (it showed `claude` on dotfiles where the API lists two).
//!
//! The README is `/readme`, which finds it whatever it is called and wherever
//! it is kept. It is asked for by the first pane that shows it, so opening a
//! repository on another tab does not ask.
//!
//! ## Neovim draws the README, and text stands in for it
//!
//! The pane has the README as text (`markdown`) the moment it arrives. Where
//! there is a Neovim that can draw it as github.com does, headings in their
//! sizes and pictures as pictures, that takes the pane over when it is ready,
//! a second later (`nvim`). It is given the clone's own file where that says
//! the same thing, so a picture kept beside it can be drawn.
//!
//! `v` opens the same thing on the whole terminal, or the text in `less`.
//!
//! ## Avatars: round, on the rows and in the pane
//!
//! Cut to a circle here, as github.com crops them with CSS: decoded, masked
//! with an anti-aliased edge and encoded again as PNG, once per avatar when it
//! lands. Both are kitty placements, which keep the transparent corners, and
//! only where the terminal answered kitty's support query; elsewhere the rows
//! and the pane are text. The row's (`Row::pictured`) is drawn in the shape of
//! the two cells it is stretched over. The pane's is square, and tui-core
//! works its box out from that. The first `EAGER_FACES` are asked for when the
//! list lands, and the rest as the cursor nears them. Until then a row wears
//! a grey disc, so the names do not shift as faces arrive.
//!
//! ## The languages bar lights up
//!
//! The ideas site's bar, in cells: block by block, with a beat before each
//! language, when the cursor arrives at the languages. Unlit blocks are drawn
//! dim, so the bar never changes length. That is the pane's bar; the one in
//! the list is always whole. `tick` asks for a redraw only when
//! another block is due, and nothing once the bar is whole.
//!
//! The avatar is fetched through `gh api`, which sends the token to GitHub's
//! API host only — never to `avatars.githubusercontent.com` (checked with
//! `--verbose`). Only that host is ever asked: the URL comes from an API
//! response, and an answer is not something to point the token at.
//!
//! ## Edits go through `gh repo edit`, and ask
//!
//! Description and topics are the two things this screen changes, both with
//! `gh repo edit`, which neither prompts nor confirms — so every item asks
//! (`Item::confirm`) and the confirm shows the filled command. A description
//! is edited from what it says now, not retyped from nothing. `enter` on the
//! topics opens one menu, to add some or remove any.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use base64::{engine::general_purpose::STANDARD, Engine};
use image::{imageops::FilterType, ImageEncoder, RgbaImage};
use serde::Deserialize;
use tui_core::{nav::Action, width::width, Canvas, Flow, Image, Pane, Row, Screen, Tick};

use crate::gh::{Fetcher, Got, Maybe, Req, PAGE};
use crate::menu::{Act, Item, Menu, Writes};
use crate::nvim::Reader;
use crate::paint::{idx, BLU, BOLD, DIM, GRY, OFF, RED};

/// The one host an avatar is fetched from. See the module header.
const AVATARS: &str = "https://avatars.githubusercontent.com/";

/// How tall the avatar is drawn, in rows.
const FACE_ROWS: u16 = 6;

/// The avatar is asked for at this size, and drawn in the pane at it.
const FACE_PX: u32 = 96;

/// How many contributors' avatars are asked for as soon as the list lands,
/// for their rows. The rest are asked for when the cursor reaches them: a
/// hundred `gh api` calls would hold up the four workers every other tab in
/// the repo shares.
const EAGER_FACES: usize = 24;

/// And this many either side of the cursor, as it moves.
const NEAR_FACES: usize = 20;

/// The bar's timing, from the ideas site's `TICK` and `BEAT`: each block
/// lights this long after the one before, and each language waits a beat
/// before its first. A frame is 16ms, so two or three blocks light per frame.
const BLOCK_MS: u128 = 8;
const BEAT_MS: u128 = 80;

/// The cells a row's text has in the list column: its 52, less the room the
/// brackets move in. Two fewer at eighty columns, which is the narrowest this
/// is laid out for; under that a row is cut with an ellipsis like any other.
const LIST: usize = 41;

/// An icon and the space after it.
const ICON: usize = 3;

/// The widest the README is set. A longer line is hard to read, and it is
/// what the reader this hands over to uses as well.
const READING: usize = 90;

/// How often a Neovim that is still starting is looked in on.
const STARTING: std::time::Duration = std::time::Duration::from_millis(30);

/// GitHub's grey, for a language linguist gives no colour.
const NO_COLOUR: [u8; 3] = [0x8b, 0x94, 0x9e];

/// Everything github.com's About column shows, bar the contributors. Topics
/// cap at twenty per repository, so `first: 20` is all of them.
const QUERY: &str = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){\
description isFork isArchived visibility viewerPermission \
stargazerCount forkCount watchers{totalCount} licenseInfo{spdxId} \
pushedAt defaultBranchRef{name} latestRelease{tagName} \
repositoryTopics(first:20){nodes{topic{name}}} \
languages(first:20,orderBy:{field:SIZE,direction:DESC}){totalSize edges{size node{name color}}}}}";

/// The About call. `-f`, never `-F`, for owner and name: `-F` converts, so a
/// repository called `123` or `true` would be sent as a number or a boolean.
pub fn about_req(repo: &str) -> Req {
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    Req::Cmd {
        args: vec![
            "api".into(),
            "graphql".into(),
            "-f".into(),
            format!("owner={owner}"),
            "-f".into(),
            format!("name={name}"),
            "-f".into(),
            format!("query={QUERY}"),
        ],
    }
}

pub fn contributors_req(repo: &str) -> Req {
    Req::Json {
        path: format!("repos/{repo}/contributors?per_page={PAGE}"),
    }
}

fn readme_req(repo: &str) -> Req {
    Req::Json {
        path: format!("repos/{repo}/readme"),
    }
}

fn profile_req(login: &str) -> Req {
    Req::Json {
        path: format!("users/{login}"),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Count {
    total_count: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct License {
    #[serde(default)]
    spdx_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    tag_name: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Named {
    name: String,
}

#[derive(Debug, Clone, Deserialize)]
struct TopicNode {
    topic: Named,
}

#[derive(Debug, Clone, Deserialize)]
struct Topics {
    nodes: Vec<TopicNode>,
}

#[derive(Debug, Clone, Deserialize)]
struct LangNode {
    name: String,
    #[serde(default)]
    color: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct LangEdge {
    size: u64,
    node: LangNode,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Langs {
    total_size: u64,
    edges: Vec<LangEdge>,
}

/// The About answer. The counts and lists are REQUIRED, so an answer of some
/// other shape is an error to show rather than a repository of zeroes.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    #[serde(default)]
    description: Option<String>,
    is_fork: bool,
    is_archived: bool,
    visibility: String,
    #[serde(default)]
    viewer_permission: Option<String>,
    stargazer_count: u64,
    fork_count: u64,
    watchers: Count,
    #[serde(default)]
    license_info: Option<License>,
    /// Absent on a repository nothing was ever pushed to, as is the branch.
    #[serde(default)]
    pushed_at: Option<String>,
    #[serde(default)]
    default_branch_ref: Option<Named>,
    #[serde(default)]
    latest_release: Option<Release>,
    repository_topics: Topics,
    #[serde(default)]
    languages: Option<Langs>,
}

impl Info {
    fn description(&self) -> Option<&str> {
        self.description.as_deref().filter(|d| !d.trim().is_empty())
    }

    fn topics(&self) -> Vec<&str> {
        self.repository_topics
            .nodes
            .iter()
            .map(|n| n.topic.name.as_str())
            .collect()
    }

    fn langs(&self) -> &[LangEdge] {
        self.languages.as_ref().map_or(&[], |l| &l.edges)
    }

    fn lang_total(&self) -> u64 {
        self.languages.as_ref().map_or(0, |l| l.total_size)
    }

    /// Visibility, license, and the default branch with when it was last
    /// pushed to. GitHub does not say which license it is for one it cannot
    /// match, only that there is a file.
    fn facts(&self) -> String {
        let seen = self.visibility.to_lowercase();
        let mut parts = vec![format!(
            "{}{seen}{}",
            if seen == "public" { "\u{1f30e} " } else { "" },
            if self.is_fork { " fork" } else { "" },
        )];
        let license = match &self.license_info {
            Some(l) => match l.spdx_id.as_deref() {
                Some(id) if id != "NOASSERTION" => id,
                _ => "other license",
            },
            None => "no license",
        };
        parts.push(format!("\u{1f4dc} {license}"));
        if let Some(b) = &self.default_branch_ref {
            let age = self
                .pushed_at
                .as_deref()
                .and_then(crate::time::epoch)
                .map(
                    |at| match crate::time::age(crate::time::now() - at).as_str() {
                        "now" => " \u{b7} now".to_string(),
                        age => format!(" \u{b7} {age} ago"),
                    },
                );
            parts.push(format!("\u{1f33f} {}{}", b.name, age.unwrap_or_default()));
        }
        spaced(&parts)
    }

    fn counts(&self) -> String {
        let mut parts = vec![
            format!("\u{2b50} {}", compact(self.stargazer_count)),
            format!("\u{1f440} {}", compact(self.watchers.total_count)),
            format!("\u{1f374} {}", compact(self.fork_count)),
        ];
        if let Some(r) = &self.latest_release {
            parts.push(r.tag_name.clone());
        }
        spaced(&parts)
    }

    /// The description, broken to the list's width, or that there is none.
    fn description_lines(&self) -> Vec<String> {
        match self.description() {
            Some(d) => wrap(d, LIST),
            None => vec!["no description".into()],
        }
    }

    fn topic_lines(&self) -> Vec<String> {
        match self.topics() {
            t if t.is_empty() => vec!["no topics".into()],
            t => flow(&t, "  ", LIST - ICON),
        }
    }

    /// The biggest languages with their shares, on two lines at most. The
    /// pane has all of them.
    fn legend(&self) -> Vec<String> {
        let named: Vec<String> = self
            .langs()
            .iter()
            .map(|l| {
                let [r, g, b] = colour(l);
                format!(
                    "\x1b[38;2;{r};{g};{b}m\u{25cf}{OFF} {} {GRY}{}{OFF}",
                    l.node.name,
                    share(l.size, self.lang_total())
                )
            })
            .collect();
        let named: Vec<&str> = named.iter().map(String::as_str).collect();
        let mut lines = flow(&named, "   ", LIST - ICON);
        lines.truncate(2);
        lines
    }

    /// Whether `gh repo edit` will be allowed. Admin and maintain may change
    /// the description and topics; write and below may not.
    fn can_edit(&self) -> bool {
        matches!(
            self.viewer_permission.as_deref(),
            Some("ADMIN" | "MAINTAIN")
        )
    }
}

fn parse_info(v: &serde_json::Value) -> Result<Info, serde_json::Error> {
    #[derive(Deserialize)]
    struct Data {
        repository: Option<Info>,
    }
    #[derive(Deserialize)]
    struct Answer {
        data: Data,
    }
    Answer::deserialize(v)?.data.repository.ok_or_else(|| {
        serde::de::Error::custom("GitHub has no such repository, or this token cannot see it")
    })
}

/// The README as GitHub keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Readme {
    name: String,
    /// Where it is in the repository: the root, `.github` or `docs`.
    path: String,
    text: String,
}

impl Readme {
    fn parse(v: &serde_json::Value) -> Result<Self, serde_json::Error> {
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
    fn on_disk(&self, clone: &Path) -> Option<PathBuf> {
        let inside = Path::new(&self.path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
        let file = clone.join(&self.path);
        (inside && std::fs::read(&file).ok()? == self.text.as_bytes()).then_some(file)
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Person {
    login: String,
    #[serde(default)]
    avatar_url: String,
    contributions: u64,
    #[serde(rename = "type", default)]
    kind: String,
}

impl Person {
    fn is_bot(&self) -> bool {
        self.kind == "Bot"
    }

    /// Their avatar at the size it is drawn, or nothing for a URL on any
    /// other host.
    fn face(&self) -> Option<Req> {
        if !self.avatar_url.starts_with(AVATARS) {
            return None;
        }
        let join = if self.avatar_url.contains('?') {
            '&'
        } else {
            '?'
        };
        Some(Req::Image {
            url: format!("{}{join}s={FACE_PX}", self.avatar_url),
        })
    }
}

/// Where the cursor is. `layout` lists one per row, so the rows and this walk
/// are the same list read twice and cannot disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    /// A spacer.
    Nothing,
    /// The About call is out, or failed: one row says which.
    Waiting,
    Description,
    Facts,
    Counts,
    Topics,
    Langs,
    People,
    Person(usize),
    /// The contributors list is out, failed, or empty: one row says which.
    PeopleNote,
    /// The rest of what the row above says, from its second line. Drawn, and
    /// never landed on.
    More(More, usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum More {
    Description,
    Topics,
    Legend,
}

pub struct About {
    repo: String,
    fetch: Arc<Fetcher>,
    info: Maybe<Info>,
    people: Maybe<Vec<Person>>,
    /// The clone this was opened from, which may have the README too.
    clone: PathBuf,
    /// Asked for by the first pane that shows it. `Got(None)` is a repository
    /// without one.
    readme: Maybe<Option<Readme>>,
    readme_asked: bool,
    /// The README as drawn, and the width it was drawn for.
    drawn: Option<(usize, Vec<String>)>,
    /// The Neovim drawing it, and whether one was tried for this README.
    reader: Option<Reader>,
    reader_tried: bool,
    /// And whether the pane has been told it is ready.
    reader_ready: bool,
    /// Whether the pane as last drawn is left to that Neovim.
    on_canvas: bool,
    sel: usize,
    status: String,
    epoch_seen: u64,
    writes: Writes,
    wrote_seen: u64,
    /// Each contributor's avatar as drawn, by login: decoded once, when it
    /// lands, rather than on every frame.
    faces: HashMap<String, Face>,
    /// The grey disc a row wears until its avatar arrives, so the names do
    /// not shift sideways as faces land one by one.
    no_face: Option<Arc<Vec<u8>>>,
    /// When the bar started lighting, while it is.
    bar_from: Option<Instant>,
    /// Its width the last time it was drawn, and how many blocks were lit.
    bar_cells: Cell<usize>,
    bar_lit: Cell<usize>,
}

/// One avatar, cut to a circle twice over: for the pane, and in the shape of
/// a row's picture box.
struct Face {
    pane: Arc<Vec<u8>>,
    row: Option<Arc<Vec<u8>>>,
}

impl About {
    pub fn open(repo: &str, clone: &Path, fetch: Arc<Fetcher>) -> Self {
        fetch.request(about_req(repo));
        fetch.request(contributors_req(repo));
        Self {
            repo: repo.to_string(),
            fetch,
            info: Maybe::Waiting,
            people: Maybe::Waiting,
            clone: clone.to_path_buf(),
            readme: Maybe::Waiting,
            readme_asked: false,
            drawn: None,
            reader: None,
            reader_tried: false,
            reader_ready: false,
            on_canvas: false,
            sel: 0,
            status: String::new(),
            epoch_seen: 0,
            writes: Writes::default(),
            wrote_seen: 0,
            faces: HashMap::new(),
            no_face: None,
            bar_from: None,
            bar_cells: Cell::new(0),
            bar_lit: Cell::new(0),
        }
    }

    fn sync(&mut self) {
        self.info = Maybe::of(self.fetch.get(&about_req(&self.repo)), parse_info);
        self.people = Maybe::of(self.fetch.get(&contributors_req(&self.repo)), |v| {
            Vec::<Person>::deserialize(v)
        });
        let readme = match self.fetch.get(&readme_req(&self.repo)) {
            // The 404 is the README's, unless the repository could not be
            // read either.
            Some(Got::Failed(why))
                if why.contains("HTTP 404") && !matches!(self.info, Maybe::Cannot(_)) =>
            {
                Maybe::Got(None)
            }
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
        let rows = tui_core::image::supported();
        let people = match &self.people {
            Maybe::Got(p) => p.clone(),
            _ => Vec::new(),
        };
        for (n, person) in people.iter().enumerate() {
            let Some(req) = person.face() else { continue };
            // Only a terminal that can put them on rows needs them before the
            // cursor gets there.
            if rows && n < EAGER_FACES {
                self.fetch.request(req.clone());
            }
            if self.faces.contains_key(&person.login) {
                continue;
            }
            if let Some(Got::Bytes(bytes)) = self.fetch.get(&req) {
                if let Some(face) = Face::cut(&bytes, rows) {
                    self.faces.insert(person.login.clone(), face);
                }
            }
        }
        if rows && self.no_face.is_none() {
            let (w, h) = tui_core::image::row_pixels();
            let grey = RgbaImage::from_pixel(8, 8, image::Rgba([0x48, 0x4f, 0x58, 255]));
            self.no_face = disc(grey, w, h).map(Arc::new);
        }
    }

    fn refresh(&self) {
        self.fetch.refresh(about_req(&self.repo));
        self.fetch.refresh(contributors_req(&self.repo));
        if self.readme_asked {
            self.fetch.refresh(readme_req(&self.repo));
        }
    }

    fn layout(&self) -> Vec<At> {
        let mut v = Vec::new();
        match &self.info {
            Maybe::Got(info) => {
                let more = |what, lines: usize| (1..lines).map(move |n| At::More(what, n));
                v.push(At::Description);
                v.extend(more(More::Description, info.description_lines().len()));
                v.extend([At::Nothing, At::Facts, At::Counts, At::Nothing, At::Topics]);
                v.extend(more(More::Topics, info.topic_lines().len()));
                v.extend([At::Nothing, At::Langs]);
                v.extend((0..info.legend().len()).map(|n| At::More(More::Legend, n)));
            }
            _ => v.push(At::Waiting),
        }
        v.extend([At::Nothing, At::People]);
        match &self.people {
            Maybe::Got(list) if !list.is_empty() => v.extend((0..list.len()).map(At::Person)),
            _ => v.push(At::PeopleNote),
        }
        v
    }

    fn at(&self, sel: usize) -> At {
        self.layout().get(sel).copied().unwrap_or(At::Nothing)
    }

    fn got_info(&self) -> Option<&Info> {
        match &self.info {
            Maybe::Got(i) => Some(i),
            _ => None,
        }
    }

    fn got_people(&self) -> &[Person] {
        match &self.people {
            Maybe::Got(p) => p,
            _ => &[],
        }
    }

    fn edit(&self, flag: &str, value: &str) -> Vec<String> {
        vec![
            "gh".into(),
            "repo".into(),
            "edit".into(),
            self.repo.clone(),
            flag.into(),
            value.into(),
        ]
    }

    fn description_menu(&self, info: &Info) -> Menu {
        let mut items = vec![Item::new(
            "Edit description",
            "gh repo edit --description",
            Act::Prompt {
                label: "description".into(),
                initial: info.description().unwrap_or_default().to_string(),
                argv: self.edit("--description", "{}"),
            },
        )
        .confirm()
        .note(&[
            "Opens on what it says now. The confirm shows the",
            "command with the new text in it.",
        ])];
        if info.description().is_some() {
            // `--description=` rather than `--description ""`: an empty
            // argument shows as nothing in the confirm, and a confirm you
            // cannot read is not one.
            let mut clear = self.edit("--description=", "");
            clear.truncate(5);
            items.push(
                Item::new(
                    "Clear description",
                    "gh repo edit --description=",
                    Act::Run(clear),
                )
                .confirm(),
            );
        }
        Menu::new("description", &self.repo, items).marks(&self.writes)
    }

    /// Add some, or remove any: one menu for the one row the topics have.
    fn topics_menu(&self, info: &Info) -> Menu {
        let mut items = vec![Item::new(
            "Add topics",
            "gh repo edit --add-topic",
            Act::Prompt {
                label: "topic (commas for several)".into(),
                initial: String::new(),
                argv: self.edit("--add-topic", "{}"),
            },
        )
        .confirm()
        .note(&[
            "Lowercase letters, digits and hyphens, up to 50",
            "characters, at most 20 on a repository. GitHub",
            "refuses anything else, and gh says so.",
        ])];
        items.extend(info.topics().into_iter().map(|topic| {
            Item::new(
                format!("Remove {topic}"),
                "gh repo edit --remove-topic",
                Act::Run(self.edit("--remove-topic", topic)),
            )
            .confirm()
        }));
        Menu::new("topics", &self.repo, items).marks(&self.writes)
    }

    /// The browser's answer to `o`: the thing under the cursor where it has a
    /// page of its own, the repository otherwise.
    fn url(&self, sel: usize) -> String {
        let repo = format!("https://github.com/{}", self.repo);
        match self.at(sel) {
            At::People => format!("{repo}/graphs/contributors"),
            At::Person(i) => match self.got_people().get(i) {
                Some(p) if p.is_bot() => repo,
                Some(p) => format!("https://github.com/{}", p.login),
                None => repo,
            },
            _ => repo,
        }
    }

    /// The README, under its name. Asks for it the first time.
    fn readme_pane(&mut self, cols: u16, rows: u16, lines: &mut Vec<String>) {
        if !self.readme_asked {
            self.readme_asked = true;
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
            self.reader = self.readme_file().and_then(|f| Reader::open(f, size));
        }
        self.on_canvas = self.reader.as_ref().is_some_and(Reader::ready);
        if self.on_canvas {
            return;
        }
        match &self.readme {
            Maybe::Waiting => lines.push(format!("{DIM}asking github\u{2026}{OFF}")),
            Maybe::Got(None) => lines.push(format!("{DIM}This repository has no README.{OFF}")),
            Maybe::Cannot(why) => {
                lines.extend(
                    wrap(why, wide)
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
    fn readme_file(&self) -> Option<PathBuf> {
        let Maybe::Got(Some(readme)) = &self.readme else {
            return None;
        };
        // A test opens no Neovim, so it leaves no file for one either.
        if cfg!(test) || !readme.is_markdown() {
            return None;
        }
        readme.on_disk(&self.clone).or_else(|| {
            let name = format!("{}-readme.md", self.repo.replace('/', "-"));
            crate::runs::temp(&name, &readme.text)
        })
    }

    /// What `v` runs, or why it runs nothing.
    fn read(&self) -> Result<Vec<String>, String> {
        let readme = match &self.readme {
            Maybe::Got(Some(r)) => r,
            Maybe::Got(None) => return Err("this repository has no README".into()),
            Maybe::Waiting => return Err("the README is not here yet".into()),
            Maybe::Cannot(why) => return Err(why.clone()),
        };
        // Only with the pane's Neovim ready is it known that there is one.
        if self.reader.as_ref().is_some_and(Reader::ready) {
            if let Some(argv) = self
                .readme_file()
                .and_then(|f| crate::nvim::full_screen(&f))
            {
                return Ok(argv);
            }
        }
        let name = format!("{}-readme", self.repo.replace('/', "-"));
        crate::runs::pager(&name, &readme.lines(READING).join("\n"))
            .ok_or_else(|| "could not write the README to a file".to_string())
    }

    /// The block counts of the bar as last drawn.
    fn bar_counts(&self) -> Vec<usize> {
        let sizes: Vec<u64> = self
            .got_info()
            .map(|i| i.langs().iter().map(|l| l.size).collect())
            .unwrap_or_default();
        blocks(&sizes, self.bar_cells.get())
    }

    /// How many of the bar's blocks are lit: all of them, unless it is
    /// lighting.
    fn lit(&self, counts: &[usize]) -> usize {
        let all = counts.iter().sum();
        match self.bar_from {
            Some(t) => lit_at(counts, t.elapsed().as_millis()).min(all),
            None => all,
        }
    }

    fn lang_pane(&self, info: &Info, cols: u16, lines: &mut Vec<String>) {
        let langs = info.langs();
        let total = info.lang_total();
        let width = (cols as usize).saturating_sub(4).clamp(8, 60);
        let sizes: Vec<u64> = langs.iter().map(|l| l.size).collect();
        let counts = blocks(&sizes, width);
        let lit = self.lit(&counts);
        self.bar_cells.set(width);
        self.bar_lit.set(lit);
        lines.push(bar(langs, &counts, lit));
        lines.push(String::new());
        let mut before = 0;
        for (i, l) in langs.iter().enumerate() {
            // A language's line lights with its first block, as the ideas
            // site's chips do.
            let on = lit > before || counts[i] == 0 && lit >= before;
            before += counts[i];
            let pct = share(l.size, total);
            let name = &l.node.name;
            let size = kib(l.size);
            if on {
                let [r, g, b] = colour(l);
                lines.push(format!(
                    "\x1b[38;2;{r};{g};{b}m\u{25cf}{OFF} {name} {GRY}{pct}{OFF} {DIM}{size}{OFF}"
                ));
            } else {
                lines.push(format!("{UNLIT}\u{25cf} {name} {pct} {size}{OFF}"));
            }
        }
    }
}

/// A share of the total, the way github.com prints it.
fn share(part: u64, total: u64) -> String {
    if total == 0 {
        return "0%".into();
    }
    format!("{:.1}%", part as f64 * 100.0 / total as f64)
}

fn kib(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.0} KiB", bytes as f64 / 1024.0)
    }
}

/// How many blocks of `width` each language gets.
///
/// Largest remainder, so the blocks always add up to the width; then every
/// language with any code gets at least one, taken from the biggest — the
/// 0.9% of TypeScript is a block on github.com's bar and would otherwise
/// round away here.
pub(crate) fn blocks(sizes: &[u64], width: usize) -> Vec<usize> {
    let total: u128 = sizes.iter().map(|&s| s as u128).sum();
    if total == 0 || width == 0 {
        return vec![0; sizes.len()];
    }
    let w = width as u128;
    let mut out: Vec<usize> = sizes
        .iter()
        .map(|&s| (s as u128 * w / total) as usize)
        .collect();
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(sizes[i] as u128 * w % total));
    let short = width - out.iter().sum::<usize>();
    for &i in order.iter().take(short) {
        out[i] += 1;
    }
    for i in 0..sizes.len() {
        if sizes[i] > 0 && out[i] == 0 {
            let big = (0..out.len()).max_by_key(|&j| out[j]).unwrap_or(i);
            if out[big] > 1 {
                out[big] -= 1;
                out[i] = 1;
            }
        }
    }
    out
}

fn hex(s: &str) -> Option<[u8; 3]> {
    let s = s.strip_prefix('#')?;
    if s.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(s, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

fn colour(l: &LangEdge) -> [u8; 3] {
    on_dark(l.node.color.as_deref().and_then(hex).unwrap_or(NO_COLOUR))
}

/// A colour light enough to see on a dark terminal, moved towards white only
/// as far as it needs. github.com's own page is white by default, and
/// linguist's colours are picked for it: Lua is navy.
fn on_dark(mut rgb: [u8; 3]) -> [u8; 3] {
    let seen = |[r, g, b]: [u8; 3]| (2126 * r as u32 + 7152 * g as u32 + 722 * b as u32) / 10_000;
    while seen(rgb) < 90 {
        rgb = rgb.map(|c| c.saturating_add((255 - c) / 8 + 1));
    }
    rgb
}

/// A block not lit yet: there, so the bar's length never changes, and dim.
const UNLIT: &str = "\x1b[38;5;237m";

/// The bar: one block per cell, in linguist's colours, in truecolor, with the
/// first `lit` of them lit.
fn bar(langs: &[LangEdge], counts: &[usize], lit: usize) -> String {
    let mut s = String::new();
    let mut left = lit;
    for (l, &n) in langs.iter().zip(counts) {
        let on = n.min(left);
        left -= on;
        let [r, g, b] = colour(l);
        if on > 0 {
            s.push_str(&format!("\x1b[38;2;{r};{g};{b}m{}", "\u{25a0}".repeat(on)));
        }
        if n > on {
            s.push_str(&format!("{UNLIT}{}", "\u{25a0}".repeat(n - on)));
        }
    }
    s.push_str(OFF);
    s
}

/// How many blocks are lit `ms` into the animation: block `k` of language
/// `g` lights at `BLOCK_MS` per block before it plus a `BEAT_MS` per language
/// before it.
pub(crate) fn lit_at(counts: &[usize], ms: u128) -> usize {
    let mut lit = 0;
    let mut before = 0u128;
    for (g, &n) in counts.iter().enumerate() {
        for k in 0..n as u128 {
            if (before + k) * BLOCK_MS + g as u128 * BEAT_MS > ms {
                return lit;
            }
            lit += 1;
        }
        before += n as u128;
    }
    lit
}

/// The whole animation's length: when the last block lights.
fn lit_ms(counts: &[usize]) -> u128 {
    let all: usize = counts.iter().sum();
    let langs = counts.iter().filter(|&&n| n > 0).count();
    (all.saturating_sub(1) as u128) * BLOCK_MS + langs.saturating_sub(1) as u128 * BEAT_MS
}

impl Face {
    /// The pane's circle, and the row's when rows can show one. `None` when
    /// the bytes are not a PNG or JPEG this can read.
    fn cut(bytes: &[u8], rows: bool) -> Option<Self> {
        let img = image::load_from_memory(bytes).ok()?.to_rgba8();
        let pane = disc(img.clone(), FACE_PX, FACE_PX)?;
        let row = if rows {
            let (w, h) = tui_core::image::row_pixels();
            disc(img, w, h).map(Arc::new)
        } else {
            None
        };
        Some(Self {
            pane: Arc::new(pane),
            row,
        })
    }
}

/// `img` as a circle on transparency, as github.com crops an avatar, centred
/// in a `w` x `h` canvas and encoded as PNG.
///
/// The edge is anti-aliased by coverage, sixteen samples a pixel, because a
/// hard-edged circle twenty pixels across reads as a polygon.
pub(crate) fn disc(img: RgbaImage, w: u32, h: u32) -> Option<Vec<u8>> {
    let d = w.min(h).saturating_sub(2).max(4);
    let face = image::imageops::resize(&img, d, d, FilterType::Lanczos3);
    let mut canvas = RgbaImage::new(w, h);
    let (ox, oy) = ((w.saturating_sub(d)) / 2, (h.saturating_sub(d)) / 2);
    let r = d as f32 / 2.0;
    for y in 0..d {
        for x in 0..d {
            let mut inside = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = x as f32 + (sx as f32 + 0.5) / 4.0 - r;
                    let py = y as f32 + (sy as f32 + 0.5) / 4.0 - r;
                    if px * px + py * py <= r * r {
                        inside += 1;
                    }
                }
            }
            if inside == 0 {
                continue;
            }
            let mut p = *face.get_pixel(x, y);
            p.0[3] = (p.0[3] as u32 * inside / 16) as u8;
            canvas.put_pixel(ox + x, oy + y, p);
        }
    }
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(canvas.as_raw(), w, h, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(out)
}

/// `text` broken at spaces into lines of at most `width` cells.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(12);
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty()
            && tui_core::width::width(&line) + 1 + tui_core::width::width(word) > width
        {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// `parts` on one row, three spaces apart, or two where three do not fit.
fn spaced(parts: &[String]) -> String {
    let wide = parts.join("   ");
    if width(&wide) <= LIST {
        wide
    } else {
        parts.join("  ")
    }
}

/// `parts` in order on as many lines of `cells` as they take, none split.
fn flow(parts: &[&str], between: &str, cells: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for part in parts {
        match lines.last_mut() {
            Some(l) if width(l) + width(between) + width(part) <= cells => {
                l.push_str(between);
                l.push_str(part);
            }
            _ => lines.push(part.to_string()),
        }
    }
    lines
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", compact(n), if n == 1 { one } else { many })
}

/// A count the way github.com prints one: `212k`, `18.7k`, `1011`.
fn compact(n: u64) -> String {
    match n {
        0..=9_999 => n.to_string(),
        10_000..=99_999 => format!("{:.1}k", n as f64 / 1000.0).replace(".0k", "k"),
        _ => format!("{}k", n / 1000),
    }
}

impl Screen for About {
    fn title(&self) -> String {
        "about".into()
    }

    /// Arriving at the languages from anywhere else lights the bar from
    /// nothing, as the ideas site does when its view arrives. Leaving stops it.
    fn focus(&mut self, sel: usize) {
        let langs = |a: At| a == At::Langs;
        match (langs(self.at(self.sel)), langs(self.at(sel))) {
            (false, true) => {
                self.bar_from = Some(Instant::now());
                self.bar_lit.set(0);
            }
            (_, false) => self.bar_from = None,
            _ => {}
        }
        // The faces around the cursor, so scrolling a long list fills them in
        // ahead of it rather than leaving grey discs until each is landed on.
        if let (At::Person(p), true) = (self.at(sel), tui_core::image::supported()) {
            let people = self.got_people();
            let near = p.saturating_sub(NEAR_FACES)..(p + NEAR_FACES + 1).min(people.len());
            for req in people[near].iter().filter_map(Person::face) {
                self.fetch.request(req);
            }
        }
        self.sel = sel;
    }

    fn initial_sel(&self) -> usize {
        self.sel
    }

    fn tick(&mut self) -> Tick {
        if self.writes.since(&mut self.wrote_seen) {
            self.refresh();
            return Tick::Changed;
        }
        if self.fetch.landed(&mut self.epoch_seen) {
            self.sync();
            return Tick::Changed;
        }
        // The bar, while it lights: a redraw each time another block is due,
        // and a frame's wait otherwise -- never a redraw that changes nothing.
        if let Some(t) = self.bar_from {
            let counts = self.bar_counts();
            if self.bar_cells.get() == 0 || t.elapsed().as_millis() > lit_ms(&counts) {
                self.bar_from = None;
                return Tick::Changed;
            }
            if lit_at(&counts, t.elapsed().as_millis()) != self.bar_lit.get() {
                return Tick::Changed;
            }
            return Tick::Busy;
        }
        if let Some(reader) = &mut self.reader {
            // On the screen, what it draws is read by whoever draws it, and
            // reading it here would leave the loop asleep with it in hand.
            let gone = if self.on_canvas {
                reader.gone()
            } else {
                !reader.alive()
            };
            if gone {
                self.reader = None;
                return Tick::Changed;
            }
            if !self.on_canvas && !self.reader_ready {
                if reader.ready() {
                    self.reader_ready = true;
                    return Tick::Changed;
                }
                return Tick::Wake(STARTING);
            }
        }
        self.fetch.waiting()
    }

    fn rows(&mut self) -> Vec<Row> {
        let info = self.got_info();
        let people = self.got_people();
        // The second line on of something, under where its first one began.
        let more = |lines: Vec<String>, n: usize, indent: usize| {
            let mut r = Row::leaf(format!("{}{}", " ".repeat(indent), lines[n]));
            r.selectable = false;
            r
        };
        let child = |label: String| {
            let mut r = Row::leaf(label);
            r.depth = 1;
            r
        };
        // Wide enough for `dependabot[bot]`, so the commits are a column.
        let names = people.iter().map(|p| width(&p.login)).max().unwrap_or(0);
        let names = names.min(15);
        let commits = people.iter().map(|p| width(&compact(p.contributions)));
        let commits = commits.max().unwrap_or(0);
        self.layout()
            .into_iter()
            .map(|at| match (at, info) {
                (At::Nothing, _) => Row::spacer(),
                (At::Waiting, _) => match &self.info {
                    Maybe::Cannot(why) => Row::leaf("could not read the repository")
                        .detail(why.clone())
                        .badged("!", idx::RED),
                    _ => Row::leaf("asking github\u{2026}"),
                },
                (At::Description, Some(i)) => {
                    Row::leaf(format!("{BOLD}{}{OFF}", i.description_lines()[0]))
                }
                (At::More(More::Description, n), Some(i)) => {
                    let bold = |l| format!("{BOLD}{l}{OFF}");
                    more(i.description_lines().into_iter().map(bold).collect(), n, 0)
                }
                (At::Facts, Some(i)) => Row::leaf(i.facts()),
                (At::Counts, Some(i)) => {
                    let r = Row::leaf(i.counts());
                    if i.is_archived {
                        r.badged("archived", idx::YEL)
                    } else {
                        r
                    }
                }
                (At::Topics, Some(i)) => {
                    Row::leaf(format!("\u{1f516} {BLU}{}{OFF}", i.topic_lines()[0]))
                }
                (At::More(More::Topics, n), Some(i)) => {
                    let blue = |l| format!("{BLU}{l}{OFF}");
                    more(i.topic_lines().into_iter().map(blue).collect(), n, ICON)
                }
                (At::Langs, Some(i)) => {
                    let sizes: Vec<u64> = i.langs().iter().map(|l| l.size).collect();
                    let counts = blocks(&sizes, LIST - ICON);
                    Row::leaf(if sizes.is_empty() {
                        "\u{1f9ec} no languages detected".into()
                    } else {
                        format!("\u{1f9ec} {}", bar(i.langs(), &counts, LIST))
                    })
                }
                (At::More(More::Legend, n), Some(i)) => more(i.legend(), n, ICON),
                (At::People, _) => Row::leaf(format!(
                    "\u{1f465} {}",
                    match &self.people {
                        Maybe::Got(p) if p.len() >= PAGE => format!("first {PAGE} contributors"),
                        Maybe::Got(p) => plural(p.len() as u64, "contributor", "contributors"),
                        _ => "contributors".into(),
                    }
                )),
                (At::Person(p), _) => {
                    let person = &people[p];
                    let mut r = child(tui_core::width::pad(&person.login, names)).detail(format!(
                        "{:>commits$} {}",
                        compact(person.contributions),
                        if person.contributions == 1 {
                            "commit"
                        } else {
                            "commits"
                        }
                    ));
                    let face = self.faces.get(&person.login).and_then(|f| f.row.clone());
                    if let Some(png) = face.or_else(|| self.no_face.clone()) {
                        r = r.pictured(png);
                    }
                    if person.is_bot() {
                        r.badged("bot", idx::GRY)
                    } else {
                        r
                    }
                }
                (At::PeopleNote, _) => match &self.people {
                    Maybe::Cannot(why) => child("could not list contributors".into())
                        .detail(why.clone())
                        .badged("!", idx::RED),
                    Maybe::Waiting => child("asking github\u{2026}".into()),
                    Maybe::Got(_) => child("no contributors yet".into())
                        .detail("no commits on the default branch"),
                },
                // A row that needs the About answer, without one: unreachable,
                // because `layout` only lists them once it is here.
                (_, None) => Row::spacer(),
            })
            .collect()
    }

    fn canvas(&mut self) -> Option<&mut dyn Canvas> {
        self.reader
            .as_mut()
            .filter(|_| self.on_canvas)
            .and_then(Reader::canvas)
    }

    fn pane(&mut self, sel: usize, cols: u16, rows: u16) -> Pane {
        self.on_canvas = false;
        let mut lines = Vec::new();
        let wide = (cols as usize).saturating_sub(2);
        let mut image = None;
        let at = self.at(sel);
        if matches!(
            at,
            At::Description | At::Facts | At::Counts | At::Topics | At::People
        ) {
            self.readme_pane(cols, rows, &mut lines);
            return Pane { image, lines };
        }
        match (at, self.got_info()) {
            (At::Nothing, _) => {}
            (At::Waiting, _) => match &self.info {
                Maybe::Cannot(why) => {
                    lines.push(format!("{BOLD}{}{OFF}", self.repo));
                    lines.push(crate::paint::rule(cols));
                    lines.extend(
                        wrap(why, wide)
                            .into_iter()
                            .map(|l| format!("{RED}{l}{OFF}")),
                    );
                    lines.push(String::new());
                    lines.push(format!("{DIM}r asks again.{OFF}"));
                }
                _ => lines.push(format!("{DIM}asking github\u{2026}{OFF}")),
            },
            (At::Langs, Some(i)) => {
                lines.push(format!("{BOLD}languages{OFF}"));
                lines.push(crate::paint::rule(cols));
                if i.langs().is_empty() {
                    lines.push(format!("{DIM}No code linguist recognizes.{OFF}"));
                } else {
                    self.lang_pane(i, cols, &mut lines);
                }
            }
            (At::Person(p), _) => {
                let person = &self.got_people()[p];
                if let Some(face) = person.face() {
                    self.fetch.request(face.clone());
                    // The circle once it is cut. Bytes that would not decode
                    // show nothing: kitty is sent PNG, and GitHub may send JPEG.
                    image = self.faces.get(&person.login).map(|f| Image {
                        png: f.pane.to_vec(),
                        rows: FACE_ROWS,
                    });
                }
                lines.push(format!("{BOLD}{}{OFF}", person.login));
                if !person.is_bot() {
                    let who = profile_req(&person.login);
                    self.fetch.request(who.clone());
                    if let Maybe::Got(Some(name)) = Maybe::of(self.fetch.get(&who), |v| {
                        Option::<String>::deserialize(&v["name"])
                    }) {
                        lines.push(format!("{GRY}{name}{OFF}"));
                    }
                }
                lines.push(crate::paint::rule(cols));
                lines.push(plural(person.contributions, "commit", "commits"));
                if person.is_bot() {
                    lines.push(format!("{GRY}an app, not a person{OFF}"));
                } else {
                    lines.push(String::new());
                    lines.push(format!("{DIM}o opens their profile{OFF}"));
                }
            }
            (At::PeopleNote, _) => {
                lines.push(format!("{BOLD}contributors{OFF}"));
                lines.push(crate::paint::rule(cols));
                match &self.people {
                    Maybe::Cannot(why) => lines.extend(
                        wrap(why, wide)
                            .into_iter()
                            .map(|l| format!("{RED}{l}{OFF}")),
                    ),
                    Maybe::Waiting => lines.push(format!("{DIM}asking github\u{2026}{OFF}")),
                    Maybe::Got(_) => lines.push(format!("{DIM}No commits yet.{OFF}")),
                }
            }
            _ => {}
        }
        Pane { image, lines }
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();
        let at = self.at(sel);
        let editable = matches!(at, At::Description | At::Topics);
        match (action, at) {
            (Action::Activate, _) if editable => {
                match self.got_info().map(Info::can_edit) {
                    None => return Flow::Continue,
                    Some(false) => {
                        self.status = format!("changing {} needs admin or maintain", self.repo);
                        return Flow::Dirty;
                    }
                    Some(true) => {}
                }
                let Some(info) = self.got_info() else {
                    return Flow::Continue;
                };
                let menu = match at {
                    At::Description => self.description_menu(info),
                    _ => self.topics_menu(info),
                };
                Flow::Push(Box::new(menu))
            }
            (Action::Key('v'), _) => match self.read() {
                Ok(argv) => Flow::Detach(argv),
                Err(why) => {
                    self.status = why;
                    Flow::Dirty
                }
            },
            (Action::Key('o'), _) => {
                self.status = crate::browse(&self.url(sel));
                Flow::Dirty
            }
            (Action::Key('r'), _) => {
                self.refresh();
                Flow::Dirty
            }
            _ => Flow::Continue,
        }
    }

    fn footer(&self) -> String {
        if !self.status.is_empty() {
            return self.status.clone();
        }
        let edits = self.got_info().is_some_and(Info::can_edit);
        match self.at(self.sel) {
            At::Description | At::Topics if edits => {
                "enter edit \u{b7} v read the README \u{b7} o browser \u{b7} r refresh".into()
            }
            At::Person(_) => "v read the README \u{b7} o profile \u{b7} r refresh".into(),
            _ => "v read the README \u{b7} o browser \u{b7} r refresh".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::check;

    const SLUG: &str = "roest1/dotfiles";

    /// What GitHub answered for dotfiles on 2026-12-03, trimmed of nothing.
    fn measured() -> serde_json::Value {
        serde_json::json!({"data":{"repository":{
            "description":"Terminal / Editor config for any Bash Shell. One \"make install\" on Linux.",
            "isFork":false,"isArchived":false,
            "visibility":"PUBLIC","viewerPermission":"ADMIN",
            "stargazerCount":0,"forkCount":1,"watchers":{"totalCount":0},
            "licenseInfo":{"name":"MIT License","spdxId":"MIT"},
            "pushedAt":"2026-12-03T09:00:00Z","defaultBranchRef":{"name":"main"},
            "latestRelease":null,
            "repositoryTopics":{"nodes":[{"topic":{"name":"bashrc"}},
                {"topic":{"name":"dependency-managment"}},{"topic":{"name":"dotfiles"}}]},
            "languages":{"totalSize":466964,"edges":[
                {"size":270246,"node":{"name":"Shell","color":"#89e051"}},
                {"size":99868,"node":{"name":"Lua","color":"#000080"}},
                {"size":75305,"node":{"name":"Rust","color":"#dea584"}},
                {"size":17444,"node":{"name":"Makefile","color":"#427819"}},
                {"size":4101,"node":{"name":"TypeScript","color":"#3178c6"}}]}}}})
    }

    fn people() -> serde_json::Value {
        serde_json::json!([
            {"login":"roest1","avatar_url":"https://avatars.githubusercontent.com/u/95721769?v=4",
             "contributions":570,"type":"User"},
            {"login":"dependabot[bot]","avatar_url":"https://avatars.githubusercontent.com/in/29110?v=4",
             "contributions":7,"type":"Bot"}
        ])
    }

    fn screen(info: Option<Got>, people_got: Option<Got>) -> About {
        let fetch = Arc::new(Fetcher::new(""));
        let mut a = About::open(SLUG, Path::new("/nonexistent"), fetch.clone());
        if let Some(g) = info {
            fetch.seed(about_req(SLUG), g);
        }
        if let Some(g) = people_got {
            fetch.seed(contributors_req(SLUG), g);
        }
        a.sync();
        a
    }

    fn full() -> About {
        screen(
            Some(Got::Json(Arc::new(measured()))),
            Some(Got::Json(Arc::new(people()))),
        )
    }

    fn text(row: &Row) -> String {
        format!("{} {}", row.label, row.detail.clone().unwrap_or_default())
    }

    /// Rule 1: a placeholder or error row is a row, and the walk agrees with
    /// what is drawn in every shape — including the waiting, failed and empty
    /// ones, and with groups closed.
    #[test]
    fn rows_and_at_agree_in_every_shape() {
        let failed = || Some(Got::Failed("HTTP 502".into()));
        let mut shapes = vec![
            screen(None, None),
            screen(failed(), failed()),
            screen(Some(Got::Json(Arc::new(measured()))), failed()),
            screen(None, Some(Got::Json(Arc::new(serde_json::json!([]))))),
            full(),
        ];
        let mut bare = measured();
        let repo = &mut bare["data"]["repository"];
        for gone in ["description", "licenseInfo", "pushedAt", "defaultBranchRef"] {
            repo[gone] = serde_json::Value::Null;
        }
        repo["repositoryTopics"]["nodes"] = serde_json::json!([]);
        repo["languages"] = serde_json::json!({"totalSize": 0, "edges": []});
        shapes.push(screen(Some(Got::Json(Arc::new(bare))), None));
        for a in &mut shapes {
            let rows = a.rows();
            let layout = a.layout();
            assert_eq!(rows.len(), layout.len());
            for (i, (row, at)) in rows.iter().zip(&layout).enumerate() {
                assert_eq!(a.at(i), *at);
                let lands = !matches!(at, At::Nothing | At::More(..));
                assert_eq!(row.selectable, lands, "row {i}: {at:?}");
            }
        }
    }

    /// Rule 8: a failed call says so, on a row, rather than looking like a
    /// repository with nothing to say.
    #[test]
    fn a_failure_is_said_not_shown_as_empty() {
        let mut a = screen(
            Some(Got::Failed("HTTP 502".into())),
            Some(Got::Failed("HTTP 403: too large to list".into())),
        );
        let rows: Vec<String> = a.rows().iter().map(text).collect();
        assert!(
            rows.iter()
                .any(|r| r.contains("could not read") && r.contains("502")),
            "{rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.contains("could not list") && r.contains("403")),
            "{rows:?}"
        );
    }

    /// A GraphQL answer with no repository in it is a reason, not a blank.
    #[test]
    fn no_repository_in_the_answer_is_an_error() {
        let a = screen(
            Some(Got::Json(Arc::new(
                serde_json::json!({"data":{"repository":null}}),
            ))),
            None,
        );
        assert!(matches!(&a.info, Maybe::Cannot(w) if w.contains("no such repository")));
    }

    #[test]
    fn the_measured_answer_reads_as_github_shows_it() {
        let mut a = full();
        let rows: Vec<String> = a
            .rows()
            .iter()
            .map(|r| crate::paint::unstyled(&text(r)))
            .collect();
        let has = |want: &str| assert!(rows.iter().any(|r| r.contains(want)), "{want}: {rows:#?}");
        assert!(rows[0].contains("Terminal / Editor config"));
        has("public");
        has("MIT");
        has("main \u{b7} ");
        has("\u{1f374} 1");
        has("Shell 57.9%");
        has("dependency-managment");
        has("2 contributors");
        assert!(rows
            .iter()
            .any(|r| r.contains("roest1") && r.contains("570 commits")));
    }

    /// Every row fits the column it is laid out for, whatever the words are.
    #[test]
    fn nothing_in_the_list_is_cut() {
        let mut v = measured();
        let repo = &mut v["data"]["repository"];
        repo["stargazerCount"] = 212_669.into();
        repo["latestRelease"] = serde_json::json!({"tagName": "v2.4.0"});
        let mut a = screen(
            Some(Got::Json(Arc::new(v))),
            Some(Got::Json(Arc::new(people()))),
        );
        for r in a.rows().iter().filter(|r| r.depth == 0) {
            assert!(width(&r.label) <= LIST, "{:?}", r.label);
        }
    }

    /// The counts are on one row and nowhere else.
    #[test]
    fn the_counts_appear_once() {
        let mut a = full();
        let n = a
            .rows()
            .iter()
            .filter(|r| r.label.contains('\u{1f374}'))
            .count();
        assert_eq!(n, 1);
    }

    /// Rule 2 and rule 4 over every item every menu here can build.
    #[test]
    fn every_edit_names_the_repo_and_asks_first() {
        let a = full();
        let info = a.got_info().unwrap();
        let menus = [a.description_menu(info), a.topics_menu(info)];
        let mut seen = 0;
        for m in &menus {
            for item in m.items() {
                let argv = check::argv_of(item).expect("every item runs something");
                assert!(check::names_repo(argv, SLUG), "{:?}: {argv:?}", item.label);
                assert!(
                    check::asks_first(item.asks, argv),
                    "{:?}: {argv:?}",
                    item.label
                );
                seen += 1;
            }
        }
        // Edit and clear; add, and remove each of the three.
        assert_eq!(seen, 6);
    }

    /// An empty argument is invisible in a confirm, so clearing says `=`.
    #[test]
    fn clearing_the_description_is_readable_in_the_confirm() {
        let a = full();
        let m = a.description_menu(a.got_info().unwrap());
        let clear = &m.items()[1];
        assert_eq!(
            check::argv_of(clear).unwrap(),
            &vec!["gh", "repo", "edit", SLUG, "--description="]
        );
    }

    #[test]
    fn without_admin_nothing_opens_an_edit() {
        let mut v = measured();
        v["data"]["repository"]["viewerPermission"] = "WRITE".into();
        let mut a = screen(Some(Got::Json(Arc::new(v))), None);
        for at in [At::Description, At::Topics] {
            let row = a.row_of(at);
            assert!(matches!(a.on_action(Action::Activate, row), Flow::Dirty));
            assert!(a.status.contains("needs admin"));
        }
    }

    fn readme_file(name: &str, text: &str) -> Got {
        Got::Json(Arc::new(serde_json::json!({
            "name": name, "path": name, "encoding": "base64",
            "content": STANDARD.encode(text) + "\n",
        })))
    }

    impl About {
        fn row_of(&self, at: At) -> usize {
            self.layout().iter().position(|a| *a == at).unwrap()
        }
    }

    fn pane_text(a: &mut About, at: At) -> String {
        let row = a.row_of(at);
        crate::paint::unstyled(&a.pane(row, 60, 30).lines.join("\n"))
    }

    /// Waiting, there, absent and failed are four different panes.
    #[test]
    fn the_readme_is_beside_the_list_in_every_state() {
        let mut a = full();
        assert!(pane_text(&mut a, At::Description).contains("asking github"));
        a.fetch.seed(
            readme_req(SLUG),
            readme_file("README.md", "# Dotfiles\n\nHi.\n"),
        );
        a.sync();
        assert!(pane_text(&mut a, At::Topics).contains("Dotfiles\n\nHi."));
        a.fetch.seed(
            readme_req(SLUG),
            Got::Failed("gh: Not Found (HTTP 404)".into()),
        );
        a.sync();
        assert!(pane_text(&mut a, At::Counts).contains("no README"));
        a.fetch
            .seed(readme_req(SLUG), Got::Failed("HTTP 502".into()));
        a.sync();
        assert!(pane_text(&mut a, At::Facts).contains("502"));
    }

    /// A 404 for a repository nobody here can read is not "no README".
    #[test]
    fn a_missing_repository_does_not_read_as_a_missing_readme() {
        let mut a = screen(Some(Got::Failed("no such repository".into())), None);
        a.fetch.seed(
            readme_req(SLUG),
            Got::Failed("gh: Not Found (HTTP 404)".into()),
        );
        a.sync();
        assert!(matches!(a.readme, Maybe::Cannot(_)));
    }

    /// Opening a repository on another tab must not ask for its README.
    #[test]
    fn the_readme_is_asked_for_by_the_pane_that_shows_it() {
        let mut a = full();
        assert!(!a.readme_asked);
        pane_text(&mut a, At::Langs);
        assert!(!a.readme_asked);
        pane_text(&mut a, At::Description);
        assert!(a.readme_asked);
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
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_avatar_is_asked_of_the_avatar_host_only() {
        let a = full();
        let p = &a.got_people()[0];
        assert_eq!(
            p.face(),
            Some(Req::Image {
                url: "https://avatars.githubusercontent.com/u/95721769?v=4&s=96".into()
            })
        );
        let elsewhere = Person {
            login: "x".into(),
            avatar_url: "https://api.github.com/user".into(),
            contributions: 1,
            kind: "User".into(),
        };
        assert_eq!(elsewhere.face(), None);
    }

    /// Kitty is sent PNG. Bytes that will not decode are not sent as they
    /// came, square or not a PNG at all; the name is still there.
    #[test]
    fn an_avatar_that_will_not_decode_shows_no_picture() {
        let mut a = full();
        let row = a.row_of(At::Person(0));
        assert!(a.pane(row, 60, 30).image.is_none());
        let face = a.got_people()[0].face().unwrap();
        a.fetch
            .seed(face, Got::Bytes(Arc::new(vec![0x89, b'P', b'N', b'G'])));
        a.sync();
        let pane = a.pane(row, 60, 30);
        assert!(pane.image.is_none());
        assert!(
            pane.lines[0].contains(&a.got_people()[0].login),
            "{:?}",
            pane.lines
        );
    }

    /// The blocks always fill the bar, and the smallest language still gets
    /// one — github.com draws TypeScript's 0.9% and so does this.
    #[test]
    fn the_bar_fills_its_width_and_drops_no_language() {
        let sizes = [270246, 99868, 75305, 17444, 4101];
        for width in [8, 30, 48, 60] {
            let b = blocks(&sizes, width);
            assert_eq!(b.iter().sum::<usize>(), width, "{width}: {b:?}");
            assert!(b.iter().all(|&n| n >= 1), "{width}: {b:?}");
            assert!(b[0] >= b[1] && b[1] >= b[2], "{width}: {b:?}");
        }
        assert_eq!(blocks(&[], 10), Vec::<usize>::new());
        assert_eq!(blocks(&[0, 0], 10), vec![0, 0]);
    }

    #[test]
    fn counts_are_compact_as_github_prints_them() {
        assert_eq!(compact(1011), "1011");
        assert_eq!(compact(18_712), "18.7k");
        assert_eq!(compact(20_000), "20k");
        assert_eq!(compact(212_669), "212k");
    }

    /// Every one of linguist's colours has to be seen on a dark terminal, the
    /// pure ones included.
    #[test]
    fn dark_colours_are_lightened_and_light_ones_left_alone() {
        for c in [[0, 0, 0], [0, 0, 0x80], [0, 0, 255], [255, 0, 0]] {
            let [r, g, b] = on_dark(c);
            assert!(r as u32 + g as u32 + b as u32 > 200, "{c:?}");
        }
        assert_eq!(on_dark([0x89, 0xe0, 0x51]), [0x89, 0xe0, 0x51]);
        assert_eq!(hex("#89e051"), Some([0x89, 0xe0, 0x51]));
        assert_eq!(hex("89e051"), None);
    }

    fn png(img: &RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        out
    }

    /// A circle, as github.com crops one: the corners are transparent, the
    /// middle is the picture, and the canvas is the shape it was asked for.
    #[test]
    fn an_avatar_is_cut_to_a_circle_in_the_box_it_is_drawn_in() {
        let red = RgbaImage::from_pixel(40, 40, image::Rgba([200, 30, 30, 255]));
        for (w, h) in [(96, 96), (20, 22), (24, 22)] {
            let out = image::load_from_memory(&disc(red.clone(), w, h).unwrap())
                .unwrap()
                .to_rgba8();
            assert_eq!(out.dimensions(), (w, h));
            assert_eq!(out.get_pixel(0, 0).0[3], 0, "corner of {w}x{h}");
            assert_eq!(out.get_pixel(w - 1, h - 1).0[3], 0);
            assert_eq!(out.get_pixel(w / 2, h / 2).0, [200, 30, 30, 255]);
        }
    }

    #[test]
    fn the_pane_shows_the_circle_once_the_avatar_is_cut() {
        let mut a = full();
        let face = a.got_people()[0].face().unwrap();
        let photo = png(&RgbaImage::from_pixel(
            96,
            96,
            image::Rgba([10, 120, 200, 255]),
        ));
        a.fetch.seed(face, Got::Bytes(Arc::new(photo.clone())));
        a.sync();
        let row = a.row_of(At::Person(0));
        let shown = a.pane(row, 60, 30).image.expect("a picture").png;
        assert_ne!(shown, photo, "still the square");
        let img = image::load_from_memory(&shown).unwrap().to_rgba8();
        assert_eq!(img.get_pixel(0, 0).0[3], 0);
    }

    /// Every block lights, in order, and the last one lights when the
    /// timeline says the animation ends.
    #[test]
    fn the_bar_lights_from_nothing_to_whole() {
        let counts = [20, 8, 6, 2, 1];
        let all: usize = counts.iter().sum();
        assert_eq!(lit_at(&counts, 0), 1);
        assert_eq!(lit_at(&counts, lit_ms(&counts)), all);
        assert!(lit_at(&counts, lit_ms(&counts) - 1) < all);
        let mut last = 0;
        for ms in (0..=lit_ms(&counts)).step_by(16) {
            let n = lit_at(&counts, ms);
            assert!(n >= last);
            last = n;
        }
        // The beat: the second language waits after the first is whole.
        let first_whole = (counts[0] as u128 - 1) * BLOCK_MS;
        assert_eq!(lit_at(&counts, first_whole + BEAT_MS - 1), counts[0]);
    }

    #[test]
    fn unlit_blocks_are_drawn_dim_so_the_bar_keeps_its_length() {
        let a = full();
        let langs = a.got_info().unwrap().langs();
        let counts = [3, 2, 1, 1, 1];
        let half = crate::paint::unstyled(&bar(langs, &counts, 4));
        assert_eq!(half.chars().count(), 8);
        // Lua half lit, then three languages not lit at all: one dim run each.
        assert_eq!(bar(langs, &counts, 4).matches(UNLIT).count(), 4);
    }

    /// It lights on arriving at the languages and stops when the cursor leaves.
    #[test]
    fn the_bar_animates_on_arrival_only() {
        let mut a = full();
        let head = a.row_of(At::Langs);
        a.focus(head);
        assert!(a.bar_from.is_some());
        a.focus(a.row_of(At::Description));
        assert!(a.bar_from.is_none());
    }

    /// `-f`, so a repository named like a number or a boolean stays a string.
    #[test]
    fn owner_and_name_are_sent_as_strings() {
        let Req::Cmd { args } = about_req("roest1/123") else {
            panic!("a gh command")
        };
        assert!(args.windows(2).any(|w| w == ["-f", "name=123"]), "{args:?}");
        assert!(!args.iter().any(|a| a == "-F"));
    }
}
