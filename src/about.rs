//! About: what a repository says about itself.
//!
//! github.com's right-hand column — description, topics, license, the three
//! counts, contributors and languages — as one list. The counts appear ONCE,
//! on a row of their own: github.com draws them twice (the About column and
//! the Watch/Fork/Star buttons), and here there are no buttons to repeat them.
//!
//! ## One GraphQL call, plus one REST list
//!
//! Everything but the contributors comes from a single `gh api graphql`, and
//! that is not only fewer round trips: REST's `/languages` hands back bytes per
//! language with no colours, and the colours ARE the bar. GraphQL carries
//! linguist's colour on each language node, so the bar here is painted with
//! exactly what github.com paints it with. GraphQL has no contributors field,
//! so those are `/contributors` — and that list counts commit authors GitHub
//! can match to an account, so github.com's sidebar can name more than it
//! does (it showed `claude` on dotfiles where the API lists two).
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
//! dim, so the bar never changes length. `tick` asks for a redraw only when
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
//! is edited from what it says now, not retyped from nothing.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use image::{imageops::FilterType, ImageEncoder, RgbaImage};
use serde::Deserialize;
use tui_core::{nav::Action, Flow, Image, Pane, Row, Screen, Tick};

use crate::gh::{Fetcher, Got, Maybe, Req, PAGE};
use crate::menu::{Act, Item, Menu, Writes};
use crate::paint::{idx, BOLD, DIM, GRY, OFF, ORG, RED, YEL};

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

/// GitHub's grey, for a language linguist gives no colour.
const NO_COLOUR: [u8; 3] = [0x8b, 0x94, 0x9e];

/// Everything github.com's About column shows, bar the contributors. Topics
/// cap at twenty per repository, so `first: 20` is all of them.
const QUERY: &str = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){\
description isFork isArchived visibility viewerPermission \
stargazerCount forkCount watchers{totalCount} licenseInfo{name spdxId} \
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
    name: String,
    #[serde(default)]
    spdx_id: Option<String>,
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
    License,
    Counts,
    Topics,
    Topic(usize),
    AddTopic,
    Langs,
    Lang(usize),
    People,
    Person(usize),
    /// The contributors list is out, failed, or empty: one row says which.
    PeopleNote,
}

pub struct About {
    repo: String,
    fetch: Arc<Fetcher>,
    info: Maybe<Info>,
    people: Maybe<Vec<Person>>,
    topics_open: bool,
    langs_open: bool,
    people_open: bool,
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
    pub fn open(repo: &str, fetch: Arc<Fetcher>) -> Self {
        fetch.request(about_req(repo));
        fetch.request(contributors_req(repo));
        Self {
            repo: repo.to_string(),
            fetch,
            info: Maybe::Waiting,
            people: Maybe::Waiting,
            topics_open: true,
            langs_open: true,
            people_open: true,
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
    }

    fn layout(&self) -> Vec<At> {
        let mut v = Vec::new();
        match &self.info {
            Maybe::Got(info) => {
                v.extend([
                    At::Description,
                    At::License,
                    At::Counts,
                    At::Nothing,
                    At::Topics,
                ]);
                if self.topics_open {
                    v.extend((0..info.topics().len()).map(At::Topic));
                    if info.can_edit() {
                        v.push(At::AddTopic);
                    }
                }
                v.extend([At::Nothing, At::Langs]);
                if self.langs_open {
                    v.extend((0..info.langs().len()).map(At::Lang));
                }
            }
            _ => v.push(At::Waiting),
        }
        v.extend([At::Nothing, At::People]);
        if self.people_open {
            match &self.people {
                Maybe::Got(list) if !list.is_empty() => v.extend((0..list.len()).map(At::Person)),
                _ => v.push(At::PeopleNote),
            }
        }
        v
    }

    fn at(&self, sel: usize) -> At {
        self.layout().get(sel).copied().unwrap_or(At::Nothing)
    }

    /// Whether the group `at` sits in is open, for the keys that change it.
    fn open_flag(&mut self, at: At) -> Option<&mut bool> {
        match at {
            At::Topics | At::Topic(_) | At::AddTopic => Some(&mut self.topics_open),
            At::Langs | At::Lang(_) => Some(&mut self.langs_open),
            At::People | At::Person(_) | At::PeopleNote => Some(&mut self.people_open),
            _ => None,
        }
    }

    fn row_of(&self, at: At) -> usize {
        self.layout().iter().position(|a| *a == at).unwrap_or(0)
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

    fn topic_menu(&self, topic: &str) -> Menu {
        let items = vec![Item::new(
            "Remove topic",
            "gh repo edit --remove-topic",
            Act::Run(self.edit("--remove-topic", topic)),
        )
        .confirm()];
        Menu::new("topic", topic, items).marks(&self.writes)
    }

    fn add_topic_menu(&self) -> Menu {
        let items = vec![Item::new(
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
        Menu::new("topics", &self.repo, items).marks(&self.writes)
    }

    /// The browser's answer to `o`: the thing under the cursor where it has a
    /// page of its own, the repository otherwise.
    fn url(&self, sel: usize) -> String {
        let repo = format!("https://github.com/{}", self.repo);
        match self.at(sel) {
            At::Topic(i) => self
                .got_info()
                .and_then(|info| {
                    info.topics()
                        .get(i)
                        .map(|t| format!("https://github.com/topics/{t}"))
                })
                .unwrap_or(repo),
            At::People => format!("{repo}/graphs/contributors"),
            At::Person(i) => match self.got_people().get(i) {
                Some(p) if p.is_bot() => repo,
                Some(p) => format!("https://github.com/{}", p.login),
                None => repo,
            },
            _ => repo,
        }
    }

    /// How many of the bar's blocks are lit: all of them, unless it is
    /// lighting. Remembers what it said, for `tick` to compare against.
    /// The block counts of the bar as last drawn.
    fn bar_counts(&self) -> Vec<usize> {
        let sizes: Vec<u64> = self
            .got_info()
            .map(|i| i.langs().iter().map(|l| l.size).collect())
            .unwrap_or_default();
        blocks(&sizes, self.bar_cells.get())
    }

    fn lit(&self, counts: &[usize]) -> usize {
        let all = counts.iter().sum();
        match self.bar_from {
            Some(t) => lit_at(counts, t.elapsed().as_millis()).min(all),
            None => all,
        }
    }

    fn lang_pane(&self, info: &Info, cols: u16, mine: Option<usize>, lines: &mut Vec<String>) {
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
            let name = if Some(i) == mine {
                format!("{BOLD}{}{OFF}", l.node.name)
            } else {
                l.node.name.clone()
            };
            if on {
                let [r, g, b] = colour(l);
                lines.push(format!(
                    "\x1b[38;2;{r};{g};{b}m\u{25cf}{OFF} {name} {GRY}{pct}{OFF}"
                ));
            } else {
                lines.push(format!("{UNLIT}\u{25cf} {name} {pct}{OFF}"));
            }
        }
        if let Some(i) = mine {
            lines.push(String::new());
            lines.push(format!(
                "{DIM}{} of {} bytes linguist counted{OFF}",
                kib(langs[i].size),
                kib(total)
            ));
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
    l.node.color.as_deref().and_then(hex).unwrap_or(NO_COLOUR)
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

/// The nearest xterm-256 colour, for a `Row::badge`, which takes an index.
pub(crate) fn nearest_256([r, g, b]: [u8; 3]) -> u8 {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let near = |c: u8| {
        (0..6)
            .min_by_key(|&i| (LEVELS[i] as i32 - c as i32).abs())
            .unwrap_or(0)
    };
    let dist = |[a, b2, c]: [u8; 3]| {
        let d = |x: u8, y: u8| (x as i32 - y as i32).pow(2);
        d(a, r) + d(b2, g) + d(c, b)
    };
    let (ri, gi, bi) = (near(r), near(g), near(b));
    let cube = [LEVELS[ri], LEVELS[gi], LEVELS[bi]];
    let cube_idx = 16 + 36 * ri as u8 + 6 * gi as u8 + bi as u8;
    let avg = (r as u32 + g as u32 + b as u32) / 3;
    let step = ((avg.saturating_sub(8)) / 10).min(23) as u8;
    let grey = 8 + 10 * step;
    if dist([grey, grey, grey]) < dist(cube) {
        232 + step
    } else {
        cube_idx
    }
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
    /// nothing, as the ideas site does when its view arrives. Moving between
    /// languages does not start it again, and leaving stops it.
    fn focus(&mut self, sel: usize) {
        let langs = |a: At| matches!(a, At::Langs | At::Lang(_));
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
        self.fetch.waiting()
    }

    fn rows(&mut self) -> Vec<Row> {
        let info = self.got_info();
        let people = self.got_people();
        let group = |label: String, open: bool, detail: String| {
            let mut r = Row::leaf(label);
            r.group = true;
            r.expanded = open;
            r.detail(detail)
        };
        let child = |label: &str| {
            let mut r = Row::leaf(label);
            r.depth = 1;
            r
        };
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
                    let r = Row::leaf("\u{1f4dd} description");
                    match i.description() {
                        Some(d) => r.detail(d.to_string()),
                        None => r.detail("none"),
                    }
                }
                (At::License, Some(i)) => Row::leaf("\u{1f4dc} license").detail(
                    i.license_info
                        .as_ref()
                        .map_or("none".to_string(), |l| l.name.clone()),
                ),
                (At::Counts, Some(i)) => Row::leaf(format!(
                    "\u{2b50} {} \u{b7} \u{1f440} {} watching \u{b7} \u{1f374} {}",
                    plural(i.stargazer_count, "star", "stars"),
                    compact(i.watchers.total_count),
                    plural(i.fork_count, "fork", "forks"),
                )),
                (At::Topics, Some(i)) => group(
                    "\u{1f516} topics".into(),
                    self.topics_open,
                    match i.topics().len() {
                        0 => "none".into(),
                        n => n.to_string(),
                    },
                ),
                (At::Topic(t), Some(i)) => child(i.topics()[t]),
                (At::AddTopic, _) => child("+ add topic").detail("gh repo edit --add-topic"),
                (At::Langs, Some(i)) => group(
                    "\u{1f9ec} languages".into(),
                    self.langs_open,
                    match i.langs() {
                        [] => "none detected".into(),
                        ls => ls
                            .iter()
                            .take(3)
                            .map(|l| format!("{} {}", l.node.name, share(l.size, i.lang_total())))
                            .collect::<Vec<_>>()
                            .join(" \u{b7} "),
                    },
                ),
                (At::Lang(l), Some(i)) => {
                    let lang = &i.langs()[l];
                    child(&lang.node.name)
                        .detail(share(lang.size, i.lang_total()))
                        .badged("\u{25cf}", nearest_256(colour(lang)))
                }
                (At::People, _) => group(
                    "\u{1f465} contributors".into(),
                    self.people_open,
                    match &self.people {
                        Maybe::Got(p) if p.len() >= PAGE => format!("{PAGE}+"),
                        Maybe::Got(p) => p.len().to_string(),
                        Maybe::Waiting => "asking github\u{2026}".into(),
                        Maybe::Cannot(_) => "unreadable".into(),
                    },
                ),
                (At::Person(p), _) => {
                    let person = &people[p];
                    let mut r = child(&person.login).detail(plural(
                        person.contributions,
                        "commit",
                        "commits",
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
                    Maybe::Cannot(why) => child("could not list contributors")
                        .detail(why.clone())
                        .badged("!", idx::RED),
                    Maybe::Waiting => child("asking github\u{2026}"),
                    Maybe::Got(_) => {
                        child("no contributors yet").detail("no commits on the default branch")
                    }
                },
                // A row that needs the About answer, without one: unreachable,
                // because `layout` only lists them once it is here.
                (_, None) => Row::spacer(),
            })
            .collect()
    }

    fn pane(&mut self, sel: usize, cols: u16, _rows: u16) -> Pane {
        let mut lines = Vec::new();
        let wide = (cols as usize).saturating_sub(2);
        let mut image = None;
        let at = self.at(sel);
        let can_edit = self.got_info().is_some_and(Info::can_edit);
        let edit_hint = |lines: &mut Vec<String>, what: &str| {
            lines.push(String::new());
            if can_edit {
                lines.push(format!("{DIM}enter {what}{OFF}"));
            } else {
                lines.push(format!(
                    "{DIM}Changing it needs admin or maintain on the repository.{OFF}"
                ));
            }
        };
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
            (At::Description, Some(i)) => {
                lines.push(format!("{BOLD}{}{OFF}", self.repo));
                let mut facts = vec![i.visibility.to_lowercase()];
                if i.is_fork {
                    facts.push("fork".into());
                }
                if i.is_archived {
                    facts.push(format!("{YEL}archived{GRY}"));
                }
                lines.push(format!("{GRY}{}{OFF}", facts.join(" \u{b7} ")));
                lines.push(crate::paint::rule(cols));
                match i.description() {
                    Some(d) => lines.extend(wrap(d, wide)),
                    None => lines.push(format!("{DIM}No description.{OFF}")),
                }
                edit_hint(&mut lines, "edits or clears it");
            }
            (At::License, Some(i)) => {
                lines.push(format!("{BOLD}license{OFF}"));
                lines.push(crate::paint::rule(cols));
                match &i.license_info {
                    Some(l) => {
                        lines.push(l.name.clone());
                        if let Some(id) = l.spdx_id.as_deref().filter(|id| *id != "NOASSERTION") {
                            lines.push(format!("{GRY}SPDX {id}{OFF}"));
                        }
                    }
                    None => {
                        lines.push("No license file GitHub recognizes.".into());
                        lines.push(String::new());
                        lines.push(format!(
                            "{DIM}Without one, the default is all rights reserved.{OFF}"
                        ));
                    }
                }
            }
            (At::Counts, Some(i)) => {
                lines.push(format!("{BOLD}stars, watchers, forks{OFF}"));
                lines.push(crate::paint::rule(cols));
                lines.push(format!(
                    "\u{2b50} {}",
                    plural(i.stargazer_count, "star", "stars")
                ));
                lines.push(format!("\u{1f440} {} watching", i.watchers.total_count));
                lines.push(format!(
                    "\u{1f374} {}",
                    plural(i.fork_count, "fork", "forks")
                ));
                lines.push(String::new());
                lines.push(format!(
                    "{DIM}Watching is who gets notified of everything{OFF}"
                ));
                lines.push(format!(
                    "{DIM}here, which is not the same as starring it.{OFF}"
                ));
            }
            (At::Topics, Some(i)) => {
                lines.push(format!("{BOLD}topics{OFF}"));
                lines.push(crate::paint::rule(cols));
                match i.topics() {
                    t if t.is_empty() => lines.push(format!("{DIM}None yet.{OFF}")),
                    t => lines.extend(
                        wrap(&t.join("  "), wide)
                            .into_iter()
                            .map(|l| format!("{ORG}{l}{OFF}")),
                    ),
                }
                lines.push(String::new());
                lines.push(format!(
                    "{DIM}What github.com's search and topic pages{OFF}"
                ));
                lines.push(format!("{DIM}file the repository under.{OFF}"));
            }
            (At::Topic(t), Some(i)) => {
                let topic = i.topics()[t];
                lines.push(format!("{BOLD}{ORG}{topic}{OFF}"));
                lines.push(format!("{GRY}https://github.com/topics/{topic}{OFF}"));
                lines.push(crate::paint::rule(cols));
                edit_hint(&mut lines, "removes it");
            }
            (At::AddTopic, _) => {
                lines.push(format!("{BOLD}a new topic{OFF}"));
                lines.push(crate::paint::rule(cols));
                lines.push(format!(
                    "{DIM}enter asks for it, then confirms the command.{OFF}"
                ));
                lines.push(format!("{DIM}Several at once, separated by commas.{OFF}"));
            }
            (At::Langs, Some(i)) => {
                lines.push(format!("{BOLD}languages{OFF}"));
                lines.push(crate::paint::rule(cols));
                if i.langs().is_empty() {
                    lines.push(format!("{DIM}No code linguist recognizes.{OFF}"));
                } else {
                    self.lang_pane(i, cols, None, &mut lines);
                }
            }
            (At::Lang(l), Some(i)) => {
                lines.push(format!("{BOLD}{}{OFF}", i.langs()[l].node.name));
                lines.push(crate::paint::rule(cols));
                self.lang_pane(i, cols, Some(l), &mut lines);
            }
            (At::People, _) => {
                lines.push(format!("{BOLD}contributors{OFF}"));
                lines.push(crate::paint::rule(cols));
                lines.push(format!("{DIM}Commit authors GitHub can match to an{OFF}"));
                lines.push(format!(
                    "{DIM}account, most commits first. github.com's{OFF}"
                ));
                lines.push(format!("{DIM}sidebar can name more: it also counts{OFF}"));
                lines.push(format!("{DIM}co-authors this list does not.{OFF}"));
                if matches!(&self.people, Maybe::Got(p) if p.len() >= PAGE) {
                    lines.push(String::new());
                    lines.push(format!("{YEL}Only the first {PAGE} are listed.{OFF}"));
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
            (_, None) => {}
        }
        if !self.status.is_empty() {
            lines.push(String::new());
            lines.push(format!("{ORG}{}{OFF}", self.status));
        }
        Pane { image, lines }
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();
        let at = self.at(sel);
        let head = match at {
            At::Topic(_) | At::AddTopic => Some(At::Topics),
            At::Lang(_) => Some(At::Langs),
            At::Person(_) | At::PeopleNote => Some(At::People),
            _ => None,
        };
        let editable = matches!(at, At::Description | At::Topic(_) | At::AddTopic);
        match (action, at) {
            (Action::Activate, At::Topics | At::Langs | At::People) => {
                if let Some(o) = self.open_flag(at) {
                    *o = !*o;
                }
                Flow::Dirty
            }
            (Action::Open, At::Topics | At::Langs | At::People) => match self.open_flag(at) {
                Some(o) if !*o => {
                    *o = true;
                    Flow::Dirty
                }
                _ => Flow::Continue,
            },
            (Action::Close, At::Topics | At::Langs | At::People) => {
                if let Some(o) = self.open_flag(at) {
                    *o = false;
                }
                Flow::Dirty
            }
            // The rows under the cursor are about to go: it moves to their
            // heading rather than onto whatever slides up into its place.
            (Action::Close, _) if head.is_some() => {
                if let Some(o) = self.open_flag(at) {
                    *o = false;
                }
                self.sel = self.row_of(head.unwrap_or(At::Nothing));
                Flow::Retarget
            }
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
                    At::Topic(t) => self.topic_menu(info.topics()[t]),
                    _ => self.add_topic_menu(),
                };
                Flow::Push(Box::new(menu))
            }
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
            At::Description if edits => "enter edit \u{b7} o browser \u{b7} r refresh".into(),
            At::Topic(_) if edits => "enter remove \u{b7} o topic page \u{b7} r refresh".into(),
            At::AddTopic => "enter asks for the topic".into(),
            At::Topics | At::Langs | At::People => {
                "enter open/close \u{b7} o browser \u{b7} r refresh".into()
            }
            At::Person(_) => "o profile \u{b7} r refresh".into(),
            _ => "o browser \u{b7} r refresh".into(),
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
        let mut a = About::open(SLUG, fetch.clone());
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
        let mut closed = full();
        closed.topics_open = false;
        closed.langs_open = false;
        closed.people_open = false;
        shapes.push(closed);
        for a in &mut shapes {
            let rows = a.rows();
            let layout = a.layout();
            assert_eq!(rows.len(), layout.len());
            for (i, (row, at)) in rows.iter().zip(&layout).enumerate() {
                assert_eq!(a.at(i), *at);
                assert_eq!(row.selectable, *at != At::Nothing, "row {i}: {at:?}");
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
        let rows: Vec<String> = a.rows().iter().map(text).collect();
        assert!(rows[0].contains("Terminal / Editor config"));
        assert!(rows[1].contains("MIT License"));
        assert!(
            rows[2].contains("0 stars") && rows[2].contains("1 fork"),
            "{}",
            rows[2]
        );
        assert!(rows.iter().any(|r| r.contains("Shell 57.9%")), "{rows:?}");
        assert!(rows.iter().any(|r| r.starts_with("dependency-managment")));
        assert!(rows
            .iter()
            .any(|r| r.contains("roest1") && r.contains("570 commits")));
    }

    /// The counts are on one row and nowhere else.
    #[test]
    fn the_counts_appear_once() {
        let mut a = full();
        let n = a.rows().iter().filter(|r| r.label.contains("fork")).count();
        assert_eq!(n, 1);
    }

    /// Rule 2 and rule 4 over every item every menu here can build.
    #[test]
    fn every_edit_names_the_repo_and_asks_first() {
        let a = full();
        let info = a.got_info().unwrap();
        let menus = [
            a.description_menu(info),
            a.topic_menu("bashrc"),
            a.add_topic_menu(),
        ];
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
        assert_eq!(seen, 4);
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
        assert!(!a.layout().contains(&At::AddTopic));
        let row = a.row_of(At::Description);
        assert!(matches!(a.on_action(Action::Activate, row), Flow::Dirty));
        assert!(a.status.contains("needs admin"));
    }

    /// Closing a group from inside it leaves the cursor on its heading.
    #[test]
    fn closing_from_a_child_lands_on_the_heading() {
        let mut a = full();
        let row = a.row_of(At::Lang(2));
        assert!(matches!(a.on_action(Action::Close, row), Flow::Retarget));
        assert_eq!(a.at(a.sel), At::Langs);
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

    #[test]
    fn colours_map_to_the_nearest_of_256() {
        assert_eq!(nearest_256([0, 0, 0]), 16);
        assert_eq!(nearest_256([255, 255, 255]), 231);
        assert_eq!(nearest_256([0, 0, 0x80]), 18);
        assert_eq!(nearest_256([0x80, 0x80, 0x80]), 244);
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

    /// It lights on arriving at the languages, not on moving among them, and
    /// stops when the cursor leaves.
    #[test]
    fn the_bar_animates_on_arrival_only() {
        let mut a = full();
        let head = a.row_of(At::Langs);
        a.focus(head);
        assert!(a.bar_from.is_some());
        let started = a.bar_from;
        a.focus(a.row_of(At::Lang(1)));
        assert_eq!(a.bar_from, started);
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
