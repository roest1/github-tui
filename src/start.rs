//! What can be started by hand on this branch, and with what?
//!
//! Two screens: the repository's workflows, and a form with a row for each input the
//! chosen one declares. GitHub has no request for the inputs, so they are read from the
//! workflow's file, at the branch it would run on: that is the version that runs.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use serde::Deserialize;
use tui_core::{nav::Action, CommandLine, Flow, FooterItem, Pane, Row, Screen, Tick};
use yaml_rust2::{Yaml, YamlLoader};

use crate::about::wrap;
use crate::drafts::Fields;
use crate::gh::{percent, Fetcher, Got, Maybe, Req, IN_FLIGHT, PAGE};
use crate::keys::{key, note, said};
use crate::logs::plain;
use crate::menu::{spinner, typed_words, Writes};
use crate::paint::{idx, BOLD, DIM, GRN, GRY, OFF, ORG, RED, YEL};
use crate::readme::Readme;
use crate::sync;

/// Where a workflow somebody wrote is. GitHub lists its own beside them (CodeQL's
/// default setup, Dependabot), under paths that are no file.
const WRITTEN: &str = ".github/workflows/";

fn workflows_req(repo: &str) -> Req {
    Req::Json {
        path: format!("repos/{repo}/actions/workflows?per_page={PAGE}"),
    }
}

fn file_req(repo: &str, path: &str, branch: &str) -> Req {
    Req::Json {
        path: format!(
            "repos/{repo}/contents/{}?ref={}",
            percent(path, b"/"),
            percent(branch, b"")
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Workflow {
    name: String,
    path: String,
    state: String,
}

impl Workflow {
    fn file(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// Why GitHub would refuse to start it, whatever its file says.
    fn off(&self) -> Option<&'static str> {
        match self.state.as_str() {
            "active" => None,
            "disabled_inactivity" => Some("GitHub disabled it: nothing happened here for 60 days"),
            "disabled_fork" => Some("disabled, as every workflow of a new fork is"),
            "deleted" => Some("its file is gone"),
            _ => Some("disabled in the repository's Actions settings"),
        }
    }
}

#[derive(Deserialize)]
struct Listed {
    total_count: usize,
    workflows: Vec<Workflow>,
}

/// The workflows of a repository, to pick the one to start.
pub(crate) struct Workflows {
    repo: String,
    branch: String,
    fetch: Arc<Fetcher>,
    writes: Writes,
    epoch_seen: u64,
    listed: Maybe<Vec<Workflow>>,
    /// GitHub has more than the page asked for.
    cut: bool,
    status: String,
}

impl Workflows {
    pub(crate) fn open(repo: &str, branch: &str, fetch: Arc<Fetcher>, writes: Writes) -> Self {
        fetch.request(workflows_req(repo));
        let mut me = Self {
            repo: repo.to_string(),
            branch: branch.to_string(),
            fetch,
            writes,
            epoch_seen: 0,
            listed: Maybe::Waiting,
            cut: false,
            status: String::new(),
        };
        me.sync();
        me
    }

    fn sync(&mut self) {
        let got = Maybe::of(self.fetch.get(&workflows_req(&self.repo)), |v| {
            Listed::deserialize(v)
        });
        self.listed = match got {
            Maybe::Waiting => Maybe::Waiting,
            Maybe::Cannot(why) => Maybe::Cannot(why),
            Maybe::Got(l) => {
                self.cut = l.total_count > l.workflows.len();
                let mine = l.workflows.into_iter();
                Maybe::Got(mine.filter(|w| w.path.starts_with(WRITTEN)).collect())
            }
        };
    }

    /// The workflow of a row. `None` for the row that stands in for a list.
    fn at(&self, sel: usize) -> Option<&Workflow> {
        match &self.listed {
            Maybe::Got(all) => all.get(sel),
            _ => None,
        }
    }
}

impl Screen for Workflows {
    fn title(&self) -> String {
        format!("start a workflow \u{b7} {}", self.branch)
    }

    fn status(&self, cols: u16) -> String {
        sync::age(&self.fetch, &[workflows_req(&self.repo)], cols)
    }

    fn tick(&mut self) -> Tick {
        if self.fetch.landed(&mut self.epoch_seen) {
            self.sync();
            return Tick::Changed;
        }
        match self.fetch.waiting() {
            Tick::Idle => sync::aging(&self.fetch, &[workflows_req(&self.repo)], Tick::Idle),
            tick => tick,
        }
    }

    fn rows(&mut self) -> Vec<Row> {
        match &self.listed {
            Maybe::Waiting => vec![Row::leaf("fetching the workflows\u{2026}")],
            Maybe::Cannot(_) => vec![Row::leaf("could not list the workflows")],
            Maybe::Got(all) if all.is_empty() => vec![Row::leaf("no workflows here yet")],
            Maybe::Got(all) => all
                .iter()
                .map(|w| {
                    let row = Row::leaf(plain(&w.name)).detail(plain(w.file()));
                    match w.off() {
                        Some(_) => row.badged("disabled", idx::DIM),
                        None => row,
                    }
                })
                .collect(),
        }
    }

    fn pane(&mut self, sel: usize, cols: u16, _rows: u16) -> Pane {
        let wide = (cols as usize).saturating_sub(4);
        let mut lines = Vec::new();
        match (&self.listed, self.at(sel)) {
            (Maybe::Cannot(why), _) => {
                lines.extend(why.lines().flat_map(|l| wrap(l, wide)).map(red));
            }
            (_, Some(w)) => {
                lines.push(format!("{BOLD}{}{OFF}", plain(&w.name)));
                lines.push(format!("{GRY}{}{OFF}", plain(&w.path)));
                lines.push(String::new());
                match w.off() {
                    Some(why) => lines.extend(wrap(why, wide).into_iter().map(yellow)),
                    None => lines.extend(wrap(
                        "enter reads its file on this branch, for what it can be started with.",
                        wide,
                    )),
                }
            }
            (Maybe::Got(_), None) => lines.extend(wrap(
                "A workflow is a file in .github/workflows on the default branch.",
                wide,
            )),
            _ => {}
        }
        if self.cut {
            lines.push(String::new());
            lines.extend(wrap("GitHub has more than the first 100.", wide));
        }
        Pane { image: None, lines }
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();
        match (action, self.at(sel)) {
            (Action::Key('r'), _) => {
                self.fetch.refresh(workflows_req(&self.repo));
                Flow::Dirty
            }
            (Action::Key('o'), at) => {
                let base = format!("https://github.com/{}/actions", self.repo);
                let url = match at {
                    Some(w) => format!("{base}/workflows/{}", percent(w.file(), b"")),
                    None => base,
                };
                self.status = crate::browse(&url);
                Flow::Dirty
            }
            (Action::Activate, Some(w)) => match w.off() {
                Some(why) => {
                    self.status = why.into();
                    Flow::Dirty
                }
                None => Flow::Push(Box::new(Start::open(
                    &self.repo,
                    &self.branch,
                    w.clone(),
                    Arc::clone(&self.fetch),
                    self.writes.clone(),
                ))),
            },
            _ => Flow::Continue,
        }
    }

    fn footer(&self) -> String {
        said(self)
    }

    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        let mut items = Vec::new();
        if !self.status.is_empty() {
            items.push(note(self.status.clone()));
        }
        items.extend([
            key("enter", "open"),
            key("o", "browser"),
            key("r", "refresh"),
        ]);
        Some(items)
    }
}

fn red(l: String) -> String {
    format!("{RED}{l}{OFF}")
}

fn yellow(l: String) -> String {
    format!("{YEL}{l}{OFF}")
}

/// What may go in an input.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Takes {
    Text,
    Number,
    Tick,
    One(Vec<String>),
    Environment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Input {
    name: String,
    about: String,
    required: bool,
    /// What GitHub fills in when nothing is sent. Empty when the file has none.
    default: String,
    takes: Takes,
}

/// What a workflow's file says about starting it by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asks {
    /// It has no `workflow_dispatch`.
    Never,
    For(Vec<Input>),
}

/// A plain value as the text GitHub makes of it.
fn text(y: &Yaml) -> String {
    match y {
        Yaml::String(s) | Yaml::Real(s) => s.clone(),
        Yaml::Integer(n) => n.to_string(),
        Yaml::Boolean(b) => b.to_string(),
        _ => String::new(),
    }
}

/// Read what a workflow can be started with.
///
/// `on` is a word to a YAML 1.2 reader and `true` to a 1.1 one. It is looked for as both,
/// so that changing the reader cannot make every workflow one that takes no start.
fn asks(file: &str) -> Result<Asks, String> {
    let docs = YamlLoader::load_from_str(file).map_err(|e| e.to_string())?;
    let top = docs.first().and_then(Yaml::as_hash);
    let top = top.ok_or("it is no list of settings")?;
    let on = top
        .get(&Yaml::String("on".into()))
        .or_else(|| top.get(&Yaml::Boolean(true)))
        .ok_or("it does not say what it runs on")?;
    const BY_HAND: &str = "workflow_dispatch";
    let dispatch = match on {
        Yaml::String(one) if one == BY_HAND => return Ok(Asks::For(Vec::new())),
        Yaml::Array(all) if all.iter().any(|e| e.as_str() == Some(BY_HAND)) => {
            return Ok(Asks::For(Vec::new()))
        }
        Yaml::Hash(all) => all.get(&Yaml::String(BY_HAND.into())),
        _ => None,
    };
    let Some(dispatch) = dispatch else {
        return Ok(Asks::Never);
    };
    let Some(inputs) = dispatch["inputs"].as_hash() else {
        return Ok(Asks::For(Vec::new()));
    };
    let read = |(name, said): (&Yaml, &Yaml)| {
        let takes = match said["type"].as_str() {
            Some("number") => Takes::Number,
            Some("boolean") => Takes::Tick,
            Some("environment") => Takes::Environment,
            Some("choice") => {
                let options = said["options"].as_vec();
                Takes::One(options.into_iter().flatten().map(text).collect())
            }
            // `string`, none given, or one GitHub adds later: typed, and GitHub judges.
            _ => Takes::Text,
        };
        let default = match (text(&said["default"]), &takes) {
            (none, Takes::Tick) if none.is_empty() => "false".into(),
            (default, _) => default,
        };
        Input {
            name: text(name),
            about: text(&said["description"]),
            required: said["required"].as_bool().unwrap_or(false),
            default,
            takes,
        }
    };
    Ok(Asks::For(inputs.iter().map(read).collect()))
}

/// One row of the form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Input(usize),
    Gap,
    Go,
    /// A line in place of the form: it is on its way, or there is none to fill in.
    Said,
}

struct Running {
    argv: Vec<String>,
    req: Req,
    started: Instant,
}

/// The form that starts one workflow.
pub(crate) struct Start {
    repo: String,
    branch: String,
    flow: Workflow,
    fetch: Arc<Fetcher>,
    writes: Writes,
    epoch_seen: u64,
    asks: Maybe<Asks>,
    /// The repository's environments, asked for only when an input is one.
    envs: Maybe<Vec<String>>,
    /// What was put in, by input. One that is not here goes as its default.
    given: BTreeMap<String, String>,
    /// The input a prompt or a menu is open for.
    asking: Cell<Option<usize>>,
    armed: Option<Vec<String>>,
    running: Option<Running>,
    /// The address of the run it started, or why it did not.
    outcome: Option<Result<String, String>>,
    status: String,
}

impl Start {
    fn open(repo: &str, branch: &str, flow: Workflow, fetch: Arc<Fetcher>, writes: Writes) -> Self {
        // Again each time: the file may have been pushed to since.
        fetch.refresh(file_req(repo, &flow.path, branch));
        let mut me = Self {
            repo: repo.to_string(),
            branch: branch.to_string(),
            flow,
            fetch,
            writes,
            epoch_seen: 0,
            asks: Maybe::Waiting,
            envs: Maybe::Waiting,
            given: BTreeMap::new(),
            asking: Cell::new(None),
            armed: None,
            running: None,
            outcome: None,
            status: String::new(),
        };
        if let Some(kept) = me.writes.drafts().get(&me.key()) {
            let kept = kept.get("given").map(String::as_str).unwrap_or_default();
            me.given = serde_json::from_str(kept).unwrap_or_default();
        }
        me.sync();
        me
    }

    /// What was typed is kept under, while this form is closed. See `drafts`.
    fn key(&self) -> String {
        format!("start {} {}", self.branch, self.flow.path)
    }

    fn file(&self) -> Req {
        file_req(&self.repo, &self.flow.path, &self.branch)
    }

    fn sync(&mut self) {
        // The answer still held is of the file as it was.
        if self.fetch.flying(&self.file()) {
            return;
        }
        let read = match Maybe::of(self.fetch.get(&self.file()), Readme::parse) {
            Maybe::Waiting => Maybe::Waiting,
            Maybe::Cannot(why) if why.contains("HTTP 404") => {
                Maybe::Cannot(format!("{} is not on this branch", self.flow.file()))
            }
            Maybe::Cannot(why) => Maybe::Cannot(why),
            Maybe::Got(file) => match asks(&file.text) {
                Ok(asks) => Maybe::Got(asks),
                Err(why) => Maybe::Cannot(format!("{} cannot be read: {why}", self.flow.file())),
            },
        };
        // What was asked about is no longer sure to be what is on show.
        if read != self.asks {
            self.armed = None;
        }
        self.asks = read;
        if self.inputs().iter().any(|i| i.takes == Takes::Environment) {
            let req = crate::secrets::envs_req(&self.repo);
            self.fetch.request(req.clone());
            self.envs = Maybe::of(self.fetch.get(&req), |v| {
                #[derive(Deserialize)]
                struct Named {
                    name: String,
                }
                #[derive(Deserialize)]
                struct All {
                    environments: Vec<Named>,
                }
                let all = All::deserialize(v)?;
                Ok(all.environments.into_iter().map(|e| e.name).collect())
            });
        }
    }

    fn inputs(&self) -> &[Input] {
        match &self.asks {
            Maybe::Got(Asks::For(inputs)) => inputs,
            _ => &[],
        }
    }

    fn layout(&self) -> Vec<At> {
        let Maybe::Got(Asks::For(inputs)) = &self.asks else {
            return vec![At::Said];
        };
        let mut all: Vec<At> = (0..inputs.len()).map(At::Input).collect();
        if !all.is_empty() {
            all.push(At::Gap);
        }
        all.push(At::Go);
        all
    }

    fn at(&self, sel: usize) -> At {
        self.layout().get(sel).copied().unwrap_or(At::Gap)
    }

    /// What `input` would be started with.
    fn value<'a>(&'a self, input: &'a Input) -> &'a str {
        self.given.get(&input.name).unwrap_or(&input.default)
    }

    /// Nothing put in is the default, because that is what GitHub makes of an empty
    /// input: cleared in the form and sent empty, one would still have run with it.
    fn give(&mut self, input: &Input, value: String) {
        if value.is_empty() || value == input.default {
            self.given.remove(&input.name);
        } else {
            self.given.insert(input.name.clone(), value);
        }
        let given = serde_json::to_string(&self.given).unwrap_or_default();
        let drafts = self.writes.drafts();
        match self.given.is_empty() {
            true => drafts.forget(&self.key()),
            false => drafts.keep(&self.key(), Fields::from([("given", given)])),
        }
        self.outcome = None;
    }

    /// The required inputs with nothing in them. GitHub refuses these too, one at a time.
    fn missing(&self) -> Vec<&str> {
        let empty = |i: &&Input| i.required && self.value(i).is_empty();
        let inputs = self.inputs().iter().filter(empty);
        inputs.map(|i| i.name.as_str()).collect()
    }

    /// Every value is in it, the defaults too: the `y` is for what is on show, and a
    /// default can change in the file between the two.
    fn argv(&self) -> Vec<String> {
        // `-f` and not `-F`, which takes a value that begins with `@` as a file to read.
        let mut argv: Vec<String> = ["gh", "workflow", "run"].map(String::from).into();
        argv.push(self.flow.file().to_string());
        argv.extend(["--repo".into(), self.repo.clone()]);
        argv.extend(["--ref".into(), self.branch.clone()]);
        for input in self.inputs() {
            let value = self.value(input);
            if !value.is_empty() {
                argv.extend(["-f".into(), format!("{}={value}", input.name)]);
            }
        }
        argv
    }

    fn send(&mut self, argv: Vec<String>) {
        let req = Req::Exec {
            argv: argv.clone(),
            dir: None,
        };
        self.outcome = None;
        self.writes.send(&self.fetch, req.clone());
        self.writes.drafts().sent(&self.key(), &self.fetch, &req);
        self.running = Some(Running {
            argv,
            req,
            started: Instant::now(),
        });
    }

    /// The run it started, when that is what gh printed.
    fn run(&self) -> Option<&str> {
        let said = self.outcome.as_ref()?.as_ref().ok()?;
        let runs = format!("https://github.com/{}/actions/runs/", self.repo);
        said.to_lowercase()
            .starts_with(&runs.to_lowercase())
            .then_some(said)
    }

    /// `enter` on an input.
    fn edit(&mut self, i: usize) -> Flow {
        let Some(input) = self.inputs().get(i).cloned() else {
            return Flow::Continue;
        };
        let now = self.value(&input).to_string();
        if input.takes == Takes::Tick {
            let turned = (now != "true").to_string();
            self.give(&input, turned);
            return Flow::Dirty;
        }
        self.asking.set(Some(i));
        match self.options(&input) {
            Some(options) => Flow::Menu {
                at: options.iter().position(|o| *o == now).unwrap_or(0),
                items: options.iter().map(|o| plain(o)).collect(),
            },
            None => Flow::Ask {
                label: plain(&input.name),
                initial: now,
            },
        }
    }

    /// What there is to pick from. `None` for an input that is typed, which an
    /// environment is as well where the list of them could not be had.
    fn options(&self, input: &Input) -> Option<Vec<String>> {
        let options = match (&input.takes, &self.envs) {
            (Takes::One(options), _) => options,
            (Takes::Environment, Maybe::Got(envs)) => envs,
            _ => return None,
        };
        (!options.is_empty()).then(|| options.clone())
    }
}

/// See `Menu`'s.
impl Drop for Start {
    fn drop(&mut self) {
        if let Some(run) = &self.running {
            let what = format!("start of {} on {}", self.flow.file(), self.branch);
            crate::lost::leave(&self.fetch, &run.req, &what);
        }
    }
}

impl Screen for Start {
    fn title(&self) -> String {
        format!("start {} \u{b7} {}", plain(&self.flow.name), self.branch)
    }

    fn status(&self, cols: u16) -> String {
        sync::age(&self.fetch, &[self.file()], cols)
    }

    /// What would be started, on every row: filling in the form is writing it.
    fn command(&self) -> Option<CommandLine> {
        if let Some(run) = &self.running {
            return Some(CommandLine::new(typed_words(&run.argv, None)).acts(true));
        }
        if let Some(argv) = &self.armed {
            let line = CommandLine::new(typed_words(argv, None));
            return Some(line.acts(true).asks(true));
        }
        matches!(self.asks, Maybe::Got(Asks::For(_)))
            .then(|| CommandLine::new(typed_words(&self.argv(), None)).acts(true))
    }

    fn focus(&mut self, _sel: usize) {
        self.armed = None;
        self.status.clear();
    }

    fn tick(&mut self) -> Tick {
        let landed = self.fetch.landed(&mut self.epoch_seen);
        if landed {
            self.sync();
        }
        if let Some(run) = &self.running {
            let outcome = match self.fetch.get(&run.req) {
                Some(Got::Failed(why)) => Err(why),
                Some(Got::Denied(d)) => Err(crate::runs::denied(&d)),
                None | Some(Got::Pending) => return Tick::Wake(IN_FLIGHT),
                Some(Got::Json(v)) => Ok(v.as_str().unwrap_or_default().to_string()),
                Some(_) => Ok(String::new()),
            };
            if outcome.is_ok() {
                self.writes.drafts().forget(&self.key());
            }
            self.running = None;
            self.outcome = Some(outcome);
            return Tick::Changed;
        }
        if landed {
            return Tick::Changed;
        }
        match self.fetch.waiting() {
            Tick::Idle => sync::aging(&self.fetch, &[self.file()], Tick::Idle),
            tick => tick,
        }
    }

    fn rows(&mut self) -> Vec<Row> {
        let row = |at: At| match at {
            At::Gap => Row::spacer(),
            At::Said => Row::leaf(match &self.asks {
                Maybe::Waiting => "reading the workflow's file\u{2026}",
                Maybe::Cannot(_) => "could not read what it takes",
                Maybe::Got(_) => "cannot be started by hand",
            }),
            At::Go => {
                let row = Row::leaf("Start");
                match self.missing().as_slice() {
                    [] => row.badged("start", idx::GRN),
                    names => row.detail(format!("needs {}", plain(&names.join(", ")))),
                }
            }
            At::Input(i) => {
                let input = &self.inputs()[i];
                let (name, value) = (plain(&input.name), self.value(input));
                if input.takes == Takes::Tick {
                    let ticked = if value == "true" { "\u{2713}" } else { " " };
                    return Row::leaf(format!("[{ticked}] {name}"));
                }
                let empty = if input.required {
                    "(required)"
                } else {
                    "(empty)"
                };
                Row::leaf(name).detail(match value {
                    "" => empty.to_string(),
                    value => plain(value),
                })
            }
        };
        self.layout().into_iter().map(row).collect()
    }

    fn pane(&mut self, sel: usize, cols: u16, _rows: u16) -> Pane {
        let wide = (cols as usize).saturating_sub(4);
        let mut lines = vec![
            format!("{BOLD}{}{OFF}", plain(&self.flow.name)),
            format!("{GRY}{} on {}{OFF}", plain(self.flow.file()), self.branch),
            crate::paint::rule(cols),
        ];
        if let Some(run) = &self.running {
            lines.push(format!(
                "{ORG}{} starting\u{2026}{OFF}",
                spinner(run.started)
            ));
            return Pane { image: None, lines };
        }
        if self.armed.is_some() {
            lines.push(format!(
                "{ORG}y{OFF} to start it \u{b7} any other key cancels"
            ));
            return Pane { image: None, lines };
        }
        match &self.outcome {
            Some(Ok(_)) => {
                lines.push(format!("{GRN}\u{2713} Started{OFF}"));
                if let Some(run) = self.run() {
                    lines.extend(wrap(run, wide).iter().map(|l| format!("  {GRY}{l}{OFF}")));
                    lines.push(format!("  {ORG}o{OFF} opens the run"));
                }
                lines.push(String::new());
            }
            Some(Err(why)) => {
                lines.push(format!("{RED}\u{2717} GitHub did not start it{OFF}"));
                lines.extend(why.lines().flat_map(|l| wrap(&plain(l), wide)).map(red));
                lines.push(String::new());
            }
            None => {}
        }
        match (self.at(sel), &self.asks) {
            (_, Maybe::Cannot(why)) => {
                lines.extend(why.lines().flat_map(|l| wrap(&plain(l), wide)).map(red));
            }
            (_, Maybe::Got(Asks::Never)) => lines.extend(wrap(
                "Its file on this branch has no workflow_dispatch, which is what lets a \
                 workflow be started by hand.",
                wide,
            )),
            (At::Input(i), _) => {
                let input = &self.inputs()[i];
                lines.push(format!("{BOLD}{}{OFF}", plain(&input.name)));
                lines.extend(wrap(&plain(&input.about), wide));
                lines.push(String::new());
                let kind = match &input.takes {
                    Takes::Text => "text",
                    Takes::Number => "a number",
                    Takes::Tick => "yes or no",
                    Takes::One(_) => "one of a list",
                    Takes::Environment => "an environment",
                };
                let must = if input.required { ", required" } else { "" };
                lines.push(format!("{GRY}takes    {OFF} {kind}{must}"));
                if !input.default.is_empty() {
                    let default = plain(&input.default);
                    let mut said = wrap(&default, wide.saturating_sub(10)).into_iter();
                    let first = said.next().unwrap_or_default();
                    lines.push(format!("{GRY}default  {OFF} {first}"));
                    lines.extend(said.map(|l| format!("          {l}")));
                    if !matches!(input.takes, Takes::Tick) {
                        lines.push(format!("{DIM}Left empty, it goes as its default.{OFF}"));
                    }
                }
                if let (Takes::Environment, Maybe::Cannot(why)) = (&input.takes, &self.envs) {
                    lines.push(String::new());
                    let said = format!("The environments could not be listed: {why}");
                    lines.extend(wrap(&said, wide).into_iter().map(yellow));
                }
            }
            (At::Go, _) => match self.missing().as_slice() {
                [] => lines.extend(wrap("enter, then y, starts it on this branch.", wide)),
                names => {
                    let said = format!("Fill in {} first.", plain(&names.join(", ")));
                    lines.extend(wrap(&said, wide).into_iter().map(yellow));
                }
            },
            _ => {}
        }
        Pane { image: None, lines }
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();
        if self.running.is_some() {
            return Flow::Continue;
        }
        if let Some(argv) = self.armed.take() {
            if matches!(action, Action::Key('y') | Action::Key('Y')) {
                self.send(argv);
            }
            return Flow::Dirty;
        }
        match (action, self.at(sel)) {
            (Action::Activate, At::Input(i)) => self.edit(i),
            (Action::Key(' '), At::Input(i)) if self.inputs()[i].takes == Takes::Tick => {
                self.edit(i)
            }
            (Action::Activate, At::Go) => {
                match self.missing().as_slice() {
                    [] => self.armed = Some(self.argv()),
                    names => self.status = format!("needs {}", plain(&names.join(", "))),
                }
                Flow::Dirty
            }
            (Action::Key('o'), _) => {
                let url = match self.run() {
                    Some(run) => run.to_string(),
                    None => format!(
                        "https://github.com/{}/blob/{}/{}",
                        self.repo,
                        percent(&self.branch, b"/"),
                        percent(&self.flow.path, b"/")
                    ),
                };
                self.status = crate::browse(&url);
                Flow::Dirty
            }
            (Action::Key('r'), _) => {
                self.fetch.refresh(self.file());
                Flow::Dirty
            }
            _ => Flow::Continue,
        }
    }

    fn answered(&mut self, text: Option<String>) -> Flow {
        let asked = self.asking.take().and_then(|i| self.inputs().get(i));
        let (Some(input), Some(text)) = (asked.cloned(), text) else {
            return Flow::Dirty;
        };
        let text = text.trim();
        // GitHub starts a run with any text at all in a number (measured 2026-12-29), so
        // nothing after this would say so.
        let number = || text.parse::<f64>().is_ok_and(f64::is_finite);
        if input.takes == Takes::Number && !text.is_empty() && !number() {
            self.status = format!("{} takes a number", plain(&input.name));
            return Flow::Dirty;
        }
        self.give(&input, text.to_string());
        Flow::Dirty
    }

    fn chosen(&mut self, item: Option<usize>) -> Flow {
        let asked = self.asking.take().and_then(|i| self.inputs().get(i));
        let (Some(input), Some(item)) = (asked.cloned(), item) else {
            return Flow::Dirty;
        };
        if let Some(picked) = self.options(&input).and_then(|o| o.get(item).cloned()) {
            self.give(&input, picked);
        }
        Flow::Dirty
    }

    fn footer(&self) -> String {
        said(self)
    }

    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        if self.armed.is_some() {
            return Some(vec![key("y", "start it"), note("any other key cancels")]);
        }
        let mut items = Vec::new();
        if !self.status.is_empty() {
            items.push(note(self.status.clone()));
        }
        if matches!(self.asks, Maybe::Got(Asks::For(_))) {
            items.push(key("enter", "change, or start"));
        }
        let opens = if self.run().is_some() {
            "open the run"
        } else {
            "browser"
        };
        items.extend([key("o", opens), key("r", "refresh")]);
        Some(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gh::probe;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde_json::{json, Value};

    const SLUG: &str = "o/r";

    const EACH: &str = "\
on:
  workflow_dispatch:
    inputs:
      version:
        description: The tag to put on it
        required: true
      harbor:
        type: choice
        options: [portland, bath]
        default: portland
      target:
        type: environment
      boards:
        type: number
        default: 2
      dry_run:
        type: boolean
";

    fn flow(state: &str) -> Workflow {
        Workflow {
            name: "deploy".into(),
            path: ".github/workflows/deploy.yml".into(),
            state: state.into(),
        }
    }

    fn sent_as(file: &str) -> Value {
        json!({
            "name": "deploy.yml",
            "path": ".github/workflows/deploy.yml",
            "encoding": "base64",
            "content": STANDARD.encode(file),
        })
    }

    /// The form, with nothing answered yet.
    fn opened(writes: Writes) -> Start {
        let fetch = Arc::new(Fetcher::new(SLUG));
        Start::open(SLUG, "main", flow("active"), fetch, writes)
    }

    fn answer(form: &mut Start, file: Result<&str, &str>) {
        // Twice: the environments are asked for only once the file has been read.
        for _ in 0..2 {
            probe::land(|_, req, _| match (req, file) {
                (Req::Json { path }, _) if path.contains("/environments") => Got::Json(Arc::new(
                    json!({"environments": [{"name": "staging"}, {"name": "production"}]}),
                )),
                (_, Ok(file)) => Got::Json(Arc::new(sent_as(file))),
                (_, Err(why)) => Got::Failed(why.into()),
            });
            form.tick();
        }
    }

    fn with(file: &str) -> Start {
        let mut form = opened(Writes::default());
        answer(&mut form, Ok(file));
        form
    }

    fn row(form: &Start, name: &str) -> usize {
        let is = |at: &At| matches!(at, At::Input(i) if form.inputs()[*i].name == name);
        form.layout().iter().position(is).expect(name)
    }

    fn go(form: &Start) -> usize {
        form.layout().iter().position(|a| *a == At::Go).unwrap()
    }

    fn type_in(form: &mut Start, name: &str, text: &str) {
        let at = row(form, name);
        assert!(matches!(
            form.on_action(Action::Activate, at),
            Flow::Ask { .. }
        ));
        form.answered(Some(text.into()));
    }

    fn pick(form: &mut Start, name: &str, item: &str) {
        let at = row(form, name);
        let Flow::Menu { items, .. } = form.on_action(Action::Activate, at) else {
            panic!("{name} offers nothing to pick");
        };
        form.chosen(items.iter().position(|i| i == item));
    }

    /// The `-f` values of the command on show.
    fn fields(form: &Start) -> Vec<String> {
        let argv = form.argv();
        let after = argv.windows(2).filter(|w| w[0] == "-f");
        after.map(|w| w[1].clone()).collect()
    }

    #[test]
    fn each_type_of_input_is_read_shown_and_sent() {
        let mut form = with(EACH);
        let takes: Vec<&Takes> = form.inputs().iter().map(|i| &i.takes).collect();
        let one = Takes::One(vec!["portland".into(), "bath".into()]);
        assert_eq!(
            takes,
            [
                &Takes::Text,
                &one,
                &Takes::Environment,
                &Takes::Number,
                &Takes::Tick
            ]
        );
        // The defaults are in the command, and an input with nothing is not.
        assert_eq!(
            fields(&form),
            ["harbor=portland", "boards=2", "dry_run=false"]
        );

        type_in(&mut form, "version", " v2 ");
        pick(&mut form, "harbor", "bath");
        pick(&mut form, "target", "production");
        type_in(&mut form, "boards", "-2.5");
        let tick = row(&form, "dry_run");
        form.on_action(Action::Key(' '), tick);
        let all = [
            "version=v2",
            "harbor=bath",
            "target=production",
            "boards=-2.5",
            "dry_run=true",
        ];
        assert_eq!(fields(&form), all);
        let rows = form.rows();
        assert_eq!(rows[tick].label, "[\u{2713}] dry_run");
        assert_eq!(rows[go(&form)].badges.len(), 1);

        // Emptied, it shows and goes as its default again.
        type_in(&mut form, "boards", "");
        assert_eq!(fields(&form)[3], "boards=2");
    }

    #[test]
    fn an_environment_is_typed_when_they_cannot_be_listed() {
        let mut form = opened(Writes::default());
        probe::land(|_, _, _| Got::Json(Arc::new(sent_as(EACH))));
        form.tick();
        probe::land(|_, _, _| Got::Failed("HTTP 403".into()));
        form.tick();
        let at = row(&form, "target");
        assert!(form.pane(at, 80, 30).lines.join("\n").contains("HTTP 403"));
        type_in(&mut form, "target", "staging");
        assert!(fields(&form).contains(&"target=staging".to_string()));
    }

    /// `on` is a word to a YAML 1.2 reader and `true` to a 1.1 one.
    #[test]
    fn a_workflow_started_by_hand_is_known_however_on_is_written() {
        let none = Ok(Asks::For(Vec::new()));
        for file in [
            "on: workflow_dispatch",
            "on: [push, workflow_dispatch]",
            "on:\n  push:\n  workflow_dispatch:\n",
            "on:\n  workflow_dispatch: {}\n",
            "true:\n  workflow_dispatch:\n",
            "true: workflow_dispatch",
            "\"on\": workflow_dispatch",
        ] {
            assert_eq!(asks(file), none, "{file}");
        }
        for file in [
            "on: push",
            "on: [push, pull_request]",
            "on:\n  push:\n",
            "true: push",
        ] {
            assert_eq!(asks(file), Ok(Asks::Never), "{file}");
        }
        for file in ["", "- a list", "name: x", "on: [unclosed"] {
            assert!(asks(file).is_err(), "{file:?}");
        }
    }

    /// `gh workflow run -F version=@f` sends what the file `f` holds.
    #[test]
    fn a_value_that_begins_with_an_at_sign_is_sent_as_typed() {
        let mut form = with(EACH);
        type_in(&mut form, "version", "@/etc/hostname");
        let argv = form.argv();
        assert!(argv
            .windows(2)
            .any(|w| w == ["-f", "version=@/etc/hostname"]));
        assert!(!argv.iter().any(|a| a == "-F" || a == "--field"));
    }

    #[test]
    fn a_required_input_left_empty_stops_the_start() {
        let mut form = with(EACH);
        let at = go(&form);
        assert_eq!(form.rows()[at].detail.as_deref(), Some("needs version"));
        form.on_action(Action::Activate, at);
        assert!(form.armed.is_none());
        assert_eq!(form.status, "needs version");
    }

    #[test]
    fn a_number_that_is_none_is_not_taken() {
        let mut form = with(EACH);
        for bad in ["many", "2 boards", "inf", "NaN", "1e999"] {
            type_in(&mut form, "boards", bad);
            assert_eq!(form.status, "boards takes a number", "{bad}");
            assert!(fields(&form).contains(&"boards=2".to_string()), "{bad}");
        }
    }

    #[test]
    fn the_y_starts_what_is_on_show_and_the_run_can_be_opened() {
        let writes = Writes::default();
        let mut form = opened(writes.clone());
        answer(&mut form, Ok(EACH));
        type_in(&mut form, "version", "v2");
        probe::commands();
        let at = go(&form);
        form.on_action(Action::Activate, at);
        let shown = form.armed.clone().expect("asked");
        assert!(probe::commands().is_empty(), "sent before the y");
        form.on_action(Action::Key('y'), at);
        let sent = probe::commands().pop().expect("sent").0;
        assert_eq!(sent, shown);
        let head = [
            "gh",
            "workflow",
            "run",
            "deploy.yml",
            "--repo",
            SLUG,
            "--ref",
            "main",
        ];
        assert_eq!(sent[..head.len()], head);
        let run = "https://github.com/o/r/actions/runs/7";
        probe::land(|_, _, _| Got::Json(Arc::new(Value::String(run.into()))));
        assert!(matches!(form.tick(), Tick::Changed));
        assert_eq!(writes.count(), 1);
        assert_eq!(form.run(), Some(run));
        assert!(form.pane(at, 80, 30).lines.join("\n").contains(run));
    }

    #[test]
    fn a_refused_start_says_why_and_keeps_what_was_typed() {
        let writes = Writes::default();
        let mut form = opened(writes.clone());
        answer(&mut form, Ok(EACH));
        type_in(&mut form, "version", "v2");
        let at = go(&form);
        form.on_action(Action::Activate, at);
        form.on_action(Action::Key('y'), at);
        probe::land(|_, _, _| Got::Failed("Required input 'x' not provided".into()));
        form.tick();
        let said = form.pane(at, 80, 30).lines.join("\n");
        assert!(said.contains("not provided"), "{said}");
        drop(form);
        // Opened again, the same branch and workflow.
        let mut again = opened(writes);
        answer(&mut again, Ok(EACH));
        assert!(fields(&again).contains(&"version=v2".to_string()));
    }

    #[test]
    fn every_shape_of_the_form_has_a_row_for_each_place() {
        let no_inputs = "on: workflow_dispatch";
        let never = "on: push";
        let shapes: [(Option<Result<&str, &str>>, &str); 7] = [
            (None, "reading"),
            (Some(Err("HTTP 502")), "could not read"),
            (Some(Err("HTTP 404")), "could not read"),
            (Some(Ok("- no")), "could not read"),
            (Some(Ok(never)), "cannot be started"),
            (Some(Ok(no_inputs)), "Start"),
            (Some(Ok(EACH)), "version"),
        ];
        for (file, first) in shapes {
            let mut form = opened(Writes::default());
            if let Some(file) = file {
                answer(&mut form, file);
            }
            let rows = form.rows();
            assert_eq!(rows.len(), form.layout().len(), "{first}");
            assert!(rows[0].label.contains(first), "{:?}", rows[0].label);
            for (sel, row) in rows.iter().enumerate() {
                assert_eq!(row.selectable, form.at(sel) != At::Gap, "{first} {sel}");
            }
            assert_eq!(form.at(rows.len()), At::Gap);
            let can = matches!(form.asks, Maybe::Got(Asks::For(_)));
            assert_eq!(form.command().is_some(), can, "{first}");
            if !can {
                // Nothing there to start, whatever is pressed.
                probe::commands();
                form.on_action(Action::Activate, 0);
                form.on_action(Action::Key('y'), 0);
                assert!(form.armed.is_none() && probe::commands().is_empty());
            }
        }
    }

    #[test]
    fn a_file_the_branch_does_not_have_is_said_so() {
        let mut form = opened(Writes::default());
        answer(&mut form, Err("gh: Not Found (HTTP 404)"));
        let said = form.pane(0, 80, 30).lines.join("\n");
        assert!(said.contains("deploy.yml is not on this branch"), "{said}");
    }

    fn list(answer: Got) -> Workflows {
        let fetch = Arc::new(Fetcher::new(SLUG));
        let mut all = Workflows::open(SLUG, "main", fetch, Writes::default());
        probe::land(|_, _, _| answer.clone());
        all.tick();
        all
    }

    fn of(state: &str, path: &str) -> Value {
        json!({"name": state, "path": path, "state": state})
    }

    fn some(workflows: &[Value]) -> Got {
        let total = workflows.len();
        Got::Json(Arc::new(
            json!({"total_count": total, "workflows": workflows}),
        ))
    }

    #[test]
    fn every_shape_of_the_list_has_a_row_for_each_place() {
        let fetch = Arc::new(Fetcher::new(SLUG));
        let waiting = Workflows::open(SLUG, "main", fetch, Writes::default());
        let shapes = [
            (waiting, 0),
            (list(Got::Failed("HTTP 502".into())), 0),
            (list(some(&[])), 0),
            (list(some(&[of("active", ".github/workflows/a.yml")])), 1),
        ];
        for (mut all, workflows) in shapes {
            let rows = all.rows();
            assert_eq!(rows.len(), 1);
            assert_eq!((0..2).filter(|i| all.at(*i).is_some()).count(), workflows);
            if workflows == 0 {
                assert!(matches!(all.on_action(Action::Activate, 0), Flow::Continue));
            }
        }
    }

    #[test]
    fn a_disabled_workflow_is_listed_and_not_opened() {
        let mut all = list(some(&[
            of("disabled_manually", ".github/workflows/off.yml"),
            of("disabled_inactivity", ".github/workflows/old.yml"),
            of("active", "dynamic/github-code-scanning/codeql"),
        ]));
        // GitHub's own is no file anybody can start.
        assert_eq!(all.rows().len(), 2);
        for sel in 0..2 {
            assert_eq!(all.rows()[sel].badges.len(), 1);
            assert!(matches!(all.on_action(Action::Activate, sel), Flow::Dirty));
            assert!(all.status.contains("disabled"), "{}", all.status);
        }
    }
}
