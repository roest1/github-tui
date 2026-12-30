//! Contextual `Settings` tabs across user, org, and repository levels.
//!
//! Each level pins `⚙️ Settings` to the far-right edge of its tab strip so the
//! button sits in the exact same physical spot everywhere, opening whichever
//! settings belong to the scope you are looking at:
//!
//!   * User level (`UserSettings`): SSH & GPG Keys, token scopes, the
//!     settings GitHub exposes no API for (tokens, 2FA), and this program's
//!     own (`prefs`).
//!   * Org level (`OrgSettings`): plan, seats, profile details, and a jump to
//!     github.com's org settings.
//!   * Repo level (`RepoSettings`): Secrets and Environments (constructed only
//!     when opened, rather than fetched before the tab is ever visited).

use std::sync::Arc;

use serde::Deserialize;
use tui_core::{nav::Action, Flow, FooterItem, Pane, Row, Screen, Tick};

use crate::gh::{Fetcher, Got, Req};
use crate::keys::{key, said};
use crate::paint::{idx, BOLD, DIM, GRN, GRY, OFF, ORG, PUR, RED, YEL};
use crate::prefs;
use crate::scopes::Granted;
use crate::sync;

/// The shared tab label for Settings at every level.
pub const TAB: &str = "\u{2699}\u{fe0f} Settings";

// ─── User settings ────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum UserRow {
    Keys,
    Scopes,
    NoApi,
    Age,
}

enum Scopes {
    Granted(Granted),
    Asking,
    Unreported,
    Unknown(String),
}

pub struct UserSettings {
    fetch: Arc<Fetcher>,
    asked: bool,
    epoch_seen: u64,
    sel: usize,
    status: String,
}

impl UserSettings {
    /// What is on show from GitHub, for the age in the corner.
    fn shown(&self) -> Vec<Req> {
        vec![Self::profile_req()]
    }

    pub fn new(fetch: Arc<Fetcher>) -> Self {
        Self {
            fetch,
            asked: false,
            epoch_seen: 0,
            sel: 0,
            status: String::new(),
        }
    }

    fn profile_req() -> Req {
        Req::Json {
            path: "user".into(),
        }
    }

    fn ensure_asked(&mut self) {
        if !std::mem::replace(&mut self.asked, true) {
            self.fetch.request(Self::profile_req());
        }
    }

    fn at(&self, sel: usize) -> Option<UserRow> {
        match sel {
            0 => Some(UserRow::Keys),
            1 => Some(UserRow::Scopes),
            2 => Some(UserRow::NoApi),
            3 => Some(UserRow::Age),
            _ => None,
        }
    }

    fn scopes(&self) -> Scopes {
        let granted = self.fetch.granted();
        if !granted.is_empty() {
            return Scopes::Granted(granted);
        }
        match self.fetch.get(&Self::profile_req()) {
            Some(Got::Json(_)) => Scopes::Unreported,
            Some(Got::Denied(d)) => Scopes::Unknown(d.fix()),
            Some(Got::Failed(e)) => Scopes::Unknown(e),
            _ => Scopes::Asking,
        }
    }
}

impl Screen for UserSettings {
    fn status(&self, cols: u16) -> String {
        sync::age(&self.fetch, &self.shown(), cols)
    }

    fn title(&self) -> String {
        "settings".into()
    }

    fn focus(&mut self, sel: usize) {
        self.sel = sel;
        self.status.clear();
    }

    fn tick(&mut self) -> Tick {
        if self.fetch.landed(&mut self.epoch_seen) {
            return Tick::Changed;
        }
        sync::aging(&self.fetch, &self.shown(), self.fetch.waiting())
    }

    fn rows(&mut self) -> Vec<Row> {
        self.ensure_asked();
        let scopes_row = match self.scopes() {
            Scopes::Granted(g) => {
                Row::leaf("token scopes").detail(format!("{} granted", g.list().len()))
            }
            Scopes::Asking => Row::leaf("token scopes").detail("asking\u{2026}"),
            Scopes::Unreported => Row::leaf("token scopes").detail("none reported"),
            Scopes::Unknown(why) => Row::leaf("token scopes").detail(why).badged("!", idx::RED),
        };
        vec![
            Row::leaf("\u{1f511} Keys").detail("SSH & GPG keys"),
            scopes_row,
            Row::leaf("not available here").detail("tokens, 2FA"),
            Row::leaf("page age").detail(if prefs::ages() { "on" } else { "off" }),
        ]
    }

    fn pane(&mut self, sel: usize, cols: u16, _rows: u16) -> Pane {
        let mut lines = Vec::new();
        match self.at(sel) {
            Some(UserRow::Keys) => {
                lines.push(format!("{BOLD}\u{1f511} SSH and GPG keys{OFF}"));
                lines.push(crate::paint::rule(cols));
                lines.push("Authentication keys, signing keys and GPG keys".into());
                lines.push("registered on your account.".into());
                lines.push(String::new());
                lines.push(format!(
                    "{DIM}The Keys screen names the exact scope it needs if{OFF}"
                ));
                lines.push(format!("{DIM}your token cannot read them yet.{OFF}"));
                lines.push(String::new());
                lines.push(format!(
                    "{DIM}enter opens Keys \u{b7} o opens github.com{OFF}"
                ));
            }
            Some(UserRow::Scopes) => {
                lines.push(format!("{BOLD}What this token may do{OFF}"));
                lines.push(crate::paint::rule(cols));
                match self.scopes() {
                    Scopes::Granted(granted) => {
                        for s in granted.list() {
                            lines.push(format!("  {GRN}\u{2713}{OFF} {s}"));
                        }
                    }
                    Scopes::Asking => {
                        lines.push(format!("{DIM}waiting for the first response\u{2026}{OFF}"));
                    }
                    Scopes::Unreported => {
                        lines.push("GitHub answered, and named no scopes.".into());
                        lines.push(String::new());
                        lines.push(format!(
                            "{DIM}A fine-grained or app token has permissions{OFF}"
                        ));
                        lines.push(format!(
                            "{DIM}rather than scopes, and no header lists those.{OFF}"
                        ));
                    }
                    Scopes::Unknown(why) => {
                        lines.push(format!("{YEL}The call that would have said failed:{OFF}"));
                        lines.push(format!("{RED}{why}{OFF}"));
                    }
                }
                lines.push(String::new());
                lines.push(format!(
                    "{DIM}Read from the X-OAuth-Scopes header of whatever{OFF}"
                ));
                lines.push(format!(
                    "{DIM}call last ran, so it costs no request of its own.{OFF}"
                ));
                lines.push(String::new());
                lines.push(format!("{GRY}To widen it:{OFF}"));
                lines.push(format!(
                    "  {ORG}gh auth refresh -h github.com -s <scope>{OFF}"
                ));
                lines.push(String::new());
                lines.push(format!(
                    "{DIM}Keys names the exact scope it needs, so there is{OFF}"
                ));
                lines.push(format!("{DIM}nothing to look up.{OFF}"));
            }
            Some(UserRow::NoApi) => {
                lines.push(format!("{BOLD}Not reachable from any token{OFF}"));
                lines.push(crate::paint::rule(cols));
                lines.push(format!("  {YEL}\u{2022}{OFF} personal access tokens"));
                lines.push(format!("  {YEL}\u{2022}{OFF} two-factor settings"));
                lines.push(String::new());
                lines.push("GitHub exposes no API for either, at any scope.".into());
                lines.push(String::new());
                lines.push(format!(
                    "{DIM}Said out loud rather than shown as an empty list,{OFF}"
                ));
                lines.push(format!(
                    "{DIM}because a blank screen reads as \"none\" and would{OFF}"
                ));
                lines.push(format!("{DIM}be wrong.{OFF}"));
                lines.push(String::new());
                lines.push(format!("{GRY}github.com/settings/tokens{OFF}"));
            }
            Some(UserRow::Age) => {
                let (now, other) = match prefs::ages() {
                    true => (format!("{GRN}on{OFF}"), "off"),
                    false => ("off".into(), "on"),
                };
                lines.push(format!("{BOLD}Page age{OFF}  {now}"));
                lines.push(crate::paint::rule(cols));
                lines.push("How long ago a page was read from GitHub, in the".into());
                lines.push("top right corner of every screen: 3s ago.".into());
                lines.push(String::new());
                lines.push("It only changes what is shown. Pages keep themselves".into());
                lines.push("up to date the same way, and the corner says when".into());
                lines.push("that fails, on or off.".into());
                lines.push(String::new());
                lines.push(format!("{DIM}enter turns it {other}{OFF}"));
                lines.push(format!("{DIM}saved in {}{OFF}", prefs::shown()));
            }
            None => {}
        }
        if !self.status.is_empty() {
            lines.push(String::new());
            lines.push(self.status.clone());
        }
        Pane { image: None, lines }
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();
        match (action, self.at(sel)) {
            (Action::Activate, Some(UserRow::Keys)) => {
                Flow::Push(Box::new(crate::user::Keys::new(Arc::clone(&self.fetch))))
            }
            (Action::Activate, Some(UserRow::Age)) => {
                if let Err(why) = prefs::set_ages(!prefs::ages()) {
                    self.status = format!("{RED}not saved, so only until you quit: {why}{OFF}");
                }
                Flow::Dirty
            }
            (Action::Key('o'), Some(UserRow::Keys)) => {
                self.status = crate::browse("https://github.com/settings/keys");
                Flow::Dirty
            }
            (Action::Key('o'), Some(UserRow::Scopes | UserRow::NoApi)) => {
                self.status = crate::browse("https://github.com/settings/tokens");
                Flow::Dirty
            }
            (Action::Key('r'), _) => {
                self.fetch.refresh(Self::profile_req());
                Flow::Dirty
            }
            _ => Flow::Continue,
        }
    }

    fn footer(&self) -> String {
        said(self)
    }
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        Some(match self.at(self.sel) {
            Some(UserRow::Keys) => vec![
                key("enter", "open"),
                key("o", "browser"),
                key("r", "refresh"),
            ],
            Some(UserRow::Scopes | UserRow::NoApi) => {
                vec![key("o", "browser"), key("r", "refresh")]
            }
            Some(UserRow::Age) => {
                let other = if prefs::ages() { "turn off" } else { "turn on" };
                vec![key("enter", other), key("r", "refresh")]
            }
            None => vec![key("r", "refresh")],
        })
    }
}

// ─── Repository settings ──────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum RepoRow {
    Secrets,
    Envs,
}

/// Repository settings hub: pushes Secrets and Environments on demand so
/// neither is fetched until you ask for it.
pub struct RepoSettings {
    repo: String,
    fetch: Arc<Fetcher>,
    sel: usize,
    status: String,
}

impl RepoSettings {
    pub fn open(repo: &str, fetch: Arc<Fetcher>) -> Self {
        Self {
            repo: repo.to_string(),
            fetch,
            sel: 0,
            status: String::new(),
        }
    }

    fn at(&self, sel: usize) -> Option<RepoRow> {
        match sel {
            0 => Some(RepoRow::Secrets),
            1 => Some(RepoRow::Envs),
            _ => None,
        }
    }
}

impl Screen for RepoSettings {
    fn title(&self) -> String {
        format!("{} \u{b7} settings", self.repo)
    }

    fn focus(&mut self, sel: usize) {
        self.sel = sel;
        self.status.clear();
    }

    fn rows(&mut self) -> Vec<Row> {
        vec![
            Row::leaf("\u{1f5dd}\u{fe0f} Secrets").detail("Actions & environment secrets"),
            Row::leaf("\u{1f3af} Environments").detail("deployment gates & reviewers"),
        ]
    }

    fn pane(&mut self, sel: usize, cols: u16, _rows: u16) -> Pane {
        let mut lines = Vec::new();
        match self.at(sel) {
            Some(RepoRow::Secrets) => {
                lines.push(format!("{BOLD}\u{1f5dd}\u{fe0f} Secrets{OFF}"));
                lines.push(crate::paint::rule(cols));
                lines.push(format!(
                    "Actions secrets for {} and each deployment",
                    self.repo
                ));
                lines.push("environment.".into());
                lines.push(String::new());
                lines.push(format!(
                    "{DIM}A value is typed in a masked box and piped to gh,{OFF}"
                ));
                lines.push(format!(
                    "{DIM}which encrypts it before it leaves this machine.{OFF}"
                ));
                lines.push(String::new());
                lines.push(format!(
                    "{DIM}enter opens Secrets \u{b7} o opens github.com{OFF}"
                ));
            }
            Some(RepoRow::Envs) => {
                lines.push(format!("{BOLD}\u{1f3af} Environments{OFF}"));
                lines.push(crate::paint::rule(cols));
                lines.push("Deployment protection rules, wait timers, required".into());
                lines.push(format!("reviewers and branch policies for {}.", self.repo));
                lines.push(String::new());
                lines.push(format!(
                    "{DIM}enter opens Environments \u{b7} o opens github.com{OFF}"
                ));
            }
            None => {}
        }
        if !self.status.is_empty() {
            lines.push(String::new());
            lines.push(self.status.clone());
        }
        Pane { image: None, lines }
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();
        match (action, self.at(sel)) {
            (Action::Activate, Some(RepoRow::Secrets)) => Flow::Push(Box::new(
                crate::secrets::Secrets::open(&self.repo, Arc::clone(&self.fetch)),
            )),
            (Action::Activate, Some(RepoRow::Envs)) => Flow::Push(Box::new(
                crate::envs::Envs::open(&self.repo, Arc::clone(&self.fetch)),
            )),
            (Action::Key('o'), Some(RepoRow::Secrets)) => {
                self.status = crate::browse(&format!(
                    "https://github.com/{}/settings/secrets/actions",
                    self.repo
                ));
                Flow::Dirty
            }
            (Action::Key('o'), Some(RepoRow::Envs)) => {
                self.status = crate::browse(&format!(
                    "https://github.com/{}/settings/environments",
                    self.repo
                ));
                Flow::Dirty
            }
            _ => Flow::Continue,
        }
    }

    fn footer(&self) -> String {
        said(self)
    }
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        Some(match self.at(self.sel) {
            Some(_) => vec![key("enter", "open"), key("o", "browser")],
            None => Vec::new(),
        })
    }
}

// ─── Organisation settings ────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
struct OrgDetail {
    login: String,
    name: Option<String>,
    description: Option<String>,
    blog: Option<String>,
    location: Option<String>,
    #[serde(default)]
    public_repos: u64,
    #[serde(default)]
    owned_private_repos: u64,
    plan: Option<OrgPlan>,
}

#[derive(Debug, Clone, Deserialize)]
struct OrgPlan {
    name: String,
    #[serde(default)]
    seats: u64,
    #[serde(default)]
    filled_seats: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OrgRow {
    Plan,
    Repos,
    Profile,
    Web,
}

pub struct OrgSettings {
    login: String,
    fetch: Arc<Fetcher>,
    asked: bool,
    epoch_seen: u64,
    detail: Option<OrgDetail>,
    error: Option<String>,
    sel: usize,
    status: String,
}

impl OrgSettings {
    /// What is on show from GitHub, for the age in the corner.
    fn shown(&self) -> Vec<Req> {
        vec![self.req()]
    }

    pub fn open(fetch: Arc<Fetcher>, login: &str) -> Self {
        Self {
            login: login.to_string(),
            fetch,
            asked: false,
            epoch_seen: 0,
            detail: None,
            error: None,
            sel: 0,
            status: String::new(),
        }
    }

    fn req(&self) -> Req {
        Req::Json {
            path: format!("orgs/{}", self.login),
        }
    }

    fn ensure_asked(&mut self) {
        if !std::mem::replace(&mut self.asked, true) {
            self.fetch.request(self.req());
        }
    }

    fn sync(&mut self) {
        match self.fetch.get(&self.req()) {
            Some(Got::Json(v)) => match OrgDetail::deserialize(v.as_ref()) {
                Ok(d) => {
                    self.detail = Some(d);
                    self.error = None;
                }
                Err(e) => self.error = Some(format!("unreadable org details: {e}")),
            },
            Some(Got::Denied(d)) => {
                self.detail = None;
                self.error = Some(d.fix());
            }
            Some(Got::Failed(e)) => {
                self.detail = None;
                self.error = Some(e);
            }
            _ => {}
        }
    }

    fn at(&self, sel: usize) -> Option<OrgRow> {
        self.detail.as_ref()?;
        match sel {
            0 => Some(OrgRow::Plan),
            1 => Some(OrgRow::Repos),
            2 => Some(OrgRow::Profile),
            3 => Some(OrgRow::Web),
            _ => None,
        }
    }
}

impl Screen for OrgSettings {
    fn status(&self, cols: u16) -> String {
        sync::age(&self.fetch, &self.shown(), cols)
    }

    fn title(&self) -> String {
        format!("{} \u{b7} settings", self.login)
    }

    fn focus(&mut self, sel: usize) {
        self.sel = sel;
        self.status.clear();
    }

    fn tick(&mut self) -> Tick {
        if self.fetch.landed(&mut self.epoch_seen) {
            self.sync();
            return Tick::Changed;
        }
        sync::aging(&self.fetch, &self.shown(), self.fetch.waiting())
    }

    fn rows(&mut self) -> Vec<Row> {
        self.ensure_asked();
        if self.detail.is_none() && self.error.is_none() {
            self.sync();
        }
        if let Some(e) = &self.error {
            return vec![Row::leaf("could not read org settings")
                .detail(e.clone())
                .badged("!", idx::RED)];
        }
        let Some(d) = &self.detail else {
            return vec![Row::leaf("asking github\u{2026}").detail(format!("orgs/{}", self.login))];
        };
        let plan = match &d.plan {
            Some(p) if p.seats > 0 => {
                format!("{} \u{b7} {}/{} seats", p.name, p.filled_seats, p.seats)
            }
            Some(p) => p.name.clone(),
            None => "unknown".into(),
        };
        let repos = format!(
            "{} public, {} private",
            d.public_repos, d.owned_private_repos
        );
        let profile = d
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(&d.login)
            .to_string();
        vec![
            Row::leaf("plan").detail(plan),
            Row::leaf("repositories").detail(repos),
            Row::leaf("profile").detail(profile),
            Row::leaf("github.com settings")
                .detail(format!("organizations/{}/settings/profile", self.login)),
        ]
    }

    fn pane(&mut self, sel: usize, cols: u16, _rows: u16) -> Pane {
        let mut lines = Vec::new();
        if let Some(e) = &self.error {
            lines.push(format!("{RED}{e}{OFF}"));
            return Pane { image: None, lines };
        }
        let Some(d) = &self.detail else {
            lines.push(format!("{DIM}fetching org settings\u{2026}{OFF}"));
            return Pane { image: None, lines };
        };
        lines.push(format!("{BOLD}{PUR}{}{OFF}", d.login));
        if let Some(n) = d.name.as_deref().filter(|n| !n.is_empty() && *n != d.login) {
            lines.push(format!("{GRY}{n}{OFF}"));
        }
        if let Some(desc) = d.description.as_deref().filter(|s| !s.is_empty()) {
            lines.push(String::new());
            lines.push(desc.to_string());
        }
        lines.push(String::new());
        lines.push(crate::paint::rule(cols));
        if let Some(p) = &d.plan {
            let seats = if p.seats > 0 {
                format!(" \u{b7} {}/{} seats", p.filled_seats, p.seats)
            } else {
                String::new()
            };
            lines.push(format!("{:10} {}{seats}", "plan", p.name));
        }
        lines.push(format!(
            "{:10} {} public, {} private",
            "repos", d.public_repos, d.owned_private_repos
        ));
        for (k, v) in [("where", d.location.as_deref()), ("web", d.blog.as_deref())] {
            if let Some(v) = v.filter(|s| !s.is_empty()) {
                lines.push(format!("{k:10} {v}"));
            }
        }
        if matches!(self.at(sel), Some(OrgRow::Web)) {
            lines.push(String::new());
            lines.push(format!(
                "{DIM}o opens organizations/{}/settings/profile{OFF}",
                self.login
            ));
        }
        if !self.status.is_empty() {
            lines.push(String::new());
            lines.push(self.status.clone());
        }
        Pane { image: None, lines }
    }

    fn on_action(&mut self, action: Action, _sel: usize) -> Flow {
        self.status.clear();
        match action {
            Action::Key('o') => {
                self.status = crate::browse(&format!(
                    "https://github.com/organizations/{}/settings/profile",
                    self.login
                ));
                Flow::Dirty
            }
            Action::Key('r') => {
                self.fetch.refresh(self.req());
                Flow::Dirty
            }
            _ => Flow::Continue,
        }
    }

    fn footer(&self) -> String {
        said(self)
    }
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        Some(vec![key("o", "browser"), key("r", "refresh")])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scopes::Denied;

    #[test]
    fn the_age_is_off_until_it_is_turned_on_and_can_be_turned_off() {
        let mut s = UserSettings::new(Arc::new(Fetcher::new("")));
        let row = s.rows().len() - 1;
        assert!(s.at(row) == Some(UserRow::Age) && s.at(row + 1).is_none());
        s.focus(row);
        for (on, next) in [(false, "turn on"), (true, "turn off"), (false, "turn on")] {
            assert_eq!(prefs::ages(), on);
            assert!(s.footer().contains(next), "{}", s.footer());
            // `l` only opens or moves on.
            assert!(matches!(s.on_action(Action::Open, row), Flow::Continue));
            assert!(matches!(s.on_action(Action::Activate, row), Flow::Dirty));
        }
    }

    #[test]
    fn user_settings_rows_and_at_agree() {
        let fetch = Arc::new(Fetcher::new(""));
        let mut s = UserSettings::new(fetch);
        let rows = s.rows();
        assert_eq!(rows.len(), 4);
        for i in 0..rows.len() {
            assert!(s.at(i).is_some(), "row {i} resolved to nothing");
        }
        assert!(s.at(rows.len()).is_none());
        assert!(matches!(s.on_action(Action::Activate, 0), Flow::Push(_)));
    }

    #[test]
    fn user_settings_reports_token_scopes_and_distinguishes_failure() {
        let fetch = Arc::new(Fetcher::new(""));
        let mut s = UserSettings::new(Arc::clone(&fetch));
        assert_eq!(s.rows()[1].detail.as_deref(), Some("asking\u{2026}"));

        fetch.seed(
            UserSettings::profile_req(),
            Got::Failed("no network".into()),
        );
        assert_eq!(s.rows()[1].detail.as_deref(), Some("no network"));
        let pane = s.pane(1, 70, 20).lines.join("\n");
        assert!(pane.contains("no network"), "{pane}");

        fetch.seed(
            UserSettings::profile_req(),
            Got::Json(Arc::new(serde_json::json!({"login": "sam-dev"}))),
        );
        assert_eq!(s.rows()[1].detail.as_deref(), Some("none reported"));
    }

    #[test]
    fn repo_settings_pushes_secrets_and_environments_without_eager_requests() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        let mut s = RepoSettings::open("sam-dev/lighthouse", Arc::clone(&fetch));
        let rows = s.rows();
        assert_eq!(rows.len(), 2);
        assert!(matches!(s.at(0), Some(RepoRow::Secrets)));
        assert!(matches!(s.at(1), Some(RepoRow::Envs)));
        assert!(s.at(2).is_none());
        assert!(matches!(s.on_action(Action::Activate, 0), Flow::Push(_)));
        assert!(matches!(s.on_action(Action::Activate, 1), Flow::Push(_)));
    }

    #[test]
    fn org_settings_rows_and_at_agree_in_every_state() {
        let fetch = Arc::new(Fetcher::new(""));
        let mut s = OrgSettings::open(Arc::clone(&fetch), "harborworks");
        // Waiting
        let waiting = s.rows();
        assert_eq!(waiting.len(), 1);
        assert!(s.at(0).is_none());
        // Denied
        fetch.seed(
            s.req(),
            Got::Denied(Denied {
                accepted: vec!["read:org".into()],
                suggest: "read:org".into(),
            }),
        );
        s.sync();
        let denied = s.rows();
        assert_eq!(denied.len(), 1);
        assert_ne!(denied[0].label, waiting[0].label);
        assert!(s.at(0).is_none());
        // Answered
        fetch.seed(
            s.req(),
            Got::Json(Arc::new(serde_json::json!({
                "login": "harborworks",
                "name": "Harborworks",
                "public_repos": 2,
                "owned_private_repos": 14,
                "plan": {"name": "team", "seats": 10, "filled_seats": 8}
            }))),
        );
        s.sync();
        let got = s.rows();
        assert_eq!(got.len(), 4);
        for i in 0..got.len() {
            assert!(s.at(i).is_some());
        }
    }
}
