//! Commands that failed after the screen that sent them was closed.
//!
//! `-` closes a screen without asking it, command and all. The list underneath
//! was read again when that command landed, and nothing said it had failed: an
//! approval GitHub refused looked like one it took.
//!
//! So a screen that is dropped with a command out leaves it here, and `Told`
//! says so when it fails. Per thread and not per repository, because leaving the
//! repository is two more keys and takes less time than a merge does.

use std::cell::RefCell;
use std::sync::Arc;

use tui_core::{nav::Action, Canvas, Flow, FooterItem, Pane, Row, Screen, Split, Tabs, Tick};

use crate::gh::{headline, Fetcher, Got, Req, Secret, IN_FLIGHT};
use crate::keys::{key, note, said};
use crate::paint::{OFF, RED};

struct Left {
    fetch: Arc<Fetcher>,
    req: Req,
    what: String,
}

thread_local! {
    static LEFT: RefCell<Vec<Left>> = const { RefCell::new(Vec::new()) };
}

/// The screen that sent `req` is closing and will not hear how it went. `what`
/// names it to somebody who is looking at something else by then.
pub(crate) fn leave(fetch: &Arc<Fetcher>, req: &Req, what: &str) {
    back(fetch, req);
    // Only the answer is looked up with it, so it need not hold a secret until
    // somebody has read that it failed.
    let req = match req.clone() {
        Req::ExecStdin { argv, dir, .. } => Req::ExecStdin {
            argv,
            dir,
            stdin: Secret::new(String::new()),
        },
        req => req,
    };
    let left = Left {
        fetch: Arc::clone(fetch),
        req,
        what: format!("{} \u{b7} {}", crate::logs::plain(what), fetch.repo()),
    };
    LEFT.with_borrow_mut(|l| l.push(left));
}

/// Somebody is waiting for `req` again: it was sent once more, or the form that
/// sent it was opened again.
pub(crate) fn back(fetch: &Arc<Fetcher>, req: &Req) {
    LEFT.with_borrow_mut(|l| {
        l.retain(|left| !Arc::ptr_eq(&left.fetch, fetch) || left.req.key() != req.key());
    });
}

/// What failed and why, newest first. Forgets what worked.
fn failed() -> Vec<(String, String)> {
    LEFT.with_borrow_mut(|l| {
        let mut said = Vec::new();
        l.retain(|left| match left.fetch.get(&left.req) {
            None | Some(Got::Pending) => true,
            Some(Got::Failed(why)) => {
                said.push((left.what.clone(), why));
                true
            }
            Some(Got::Denied(d)) => {
                said.push((left.what.clone(), crate::runs::denied(&d)));
                true
            }
            Some(_) => false,
        });
        said.reverse();
        said
    })
}

/// Is one still out, so that somebody has to look again soon?
fn waiting() -> bool {
    LEFT.with_borrow(|l| {
        l.iter()
            .any(|left| matches!(left.fetch.get(&left.req), None | Some(Got::Pending)))
    })
}

/// Read, so done with. Those still out are kept.
fn read() {
    let out = |left: &Left| matches!(left.fetch.get(&left.req), None | Some(Got::Pending));
    LEFT.with_borrow_mut(|l| l.retain(out));
}

/// A tabbed screen that also says what failed behind its back.
///
/// In the footer, above the keys, until `r`: it is about something done
/// somewhere else, so no row here is the place for it, and cleared by the next
/// key like a status it would be gone before it was read.
pub struct Told {
    inner: Box<dyn Screen>,
    said: Vec<(String, String)>,
}

impl Told {
    pub fn new(inner: impl Screen + 'static) -> Self {
        Self {
            inner: Box::new(inner),
            said: Vec::new(),
        }
    }

    fn read(&mut self, action: Action, flow: Flow) -> Flow {
        if action != Action::Key('r') || self.said.is_empty() {
            return flow;
        }
        read();
        self.said.clear();
        match flow {
            Flow::Continue => Flow::Dirty,
            flow => flow,
        }
    }
}

impl Screen for Told {
    fn footer(&self) -> String {
        said(self)
    }
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        let mut keys = self.inner.footer_items()?;
        // `Host` ends with a sentence about `k` and the tabs. Beside items the
        // framework says that as it does in every other region, and the room is
        // needed: what does not fit on the line takes a row from the list.
        if keys.last().is_some_and(|item| item.key == "k") {
            keys.pop();
            keys.push(key("hjkl", "navigate"));
        }
        let Some((what, why)) = self.said.first() else {
            return Some(keys);
        };
        let more = match self.said.len() - 1 {
            0 => String::new(),
            n => format!(", and {n} more"),
        };
        let mut items = vec![
            note(format!("{RED}\u{2717} failed{more}{OFF} {what}")),
            note(crate::logs::plain(headline(why))),
            key("r", "clears this"),
        ];
        items.extend(keys);
        Some(items)
    }

    fn tick(&mut self) -> Tick {
        let tick = self.inner.tick();
        let now = failed();
        if now != self.said {
            self.said = now;
            return match tick {
                Tick::Retarget => tick,
                _ => Tick::Changed,
            };
        }
        // Every tab has its own idea of when to look again, and one with
        // nothing of its own on the way would sleep through this.
        match tick {
            Tick::Idle if waiting() => Tick::Wake(IN_FLIGHT),
            Tick::Wake(d) if waiting() => Tick::Wake(d.min(IN_FLIGHT)),
            tick => tick,
        }
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        let flow = self.inner.on_action(action, sel);
        self.read(action, flow)
    }

    fn on_sidebar(&mut self, action: Action, sel: usize) -> Flow {
        let flow = self.inner.on_sidebar(action, sel);
        self.read(action, flow)
    }

    // Not read: a key the pane does not take comes back through `on_action`.
    fn on_pane(&mut self, action: Action, sel: usize) -> Flow {
        self.inner.on_pane(action, sel)
    }

    // The rest is the screen's own.
    fn status(&self, cols: u16) -> String {
        self.inner.status(cols)
    }
    fn title(&self) -> String {
        self.inner.title()
    }
    fn tabs(&self) -> Option<Tabs> {
        self.inner.tabs()
    }
    fn rows(&mut self) -> Vec<Row> {
        self.inner.rows()
    }
    fn folds(&mut self) -> Vec<&mut bool> {
        self.inner.folds()
    }
    fn narrowed(&mut self, left: Option<&[usize]>) -> bool {
        self.inner.narrowed(left)
    }
    fn split(&self) -> Split {
        self.inner.split()
    }
    fn sidebar(&mut self) -> Vec<Row> {
        self.inner.sidebar()
    }
    fn answered(&mut self, text: Option<String>) -> Flow {
        self.inner.answered(text)
    }
    fn pane(&mut self, sel: usize, cols: u16, rows: u16) -> Pane {
        self.inner.pane(sel, cols, rows)
    }
    fn canvas(&mut self) -> Option<&mut dyn Canvas> {
        self.inner.canvas()
    }
    fn focus(&mut self, sel: usize) {
        self.inner.focus(sel);
    }
    fn initial_sel(&self) -> usize {
        self.inner.initial_sel()
    }
    fn initial_side_sel(&self) -> Option<usize> {
        self.inner.initial_side_sel()
    }
    fn opens_on_tabs(&self) -> bool {
        self.inner.opens_on_tabs()
    }
    fn name(&self) -> &'static str {
        self.inner.name()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gh::probe;
    use crate::menu::{Act, Item, Menu, Writes};
    use crate::viewer::Viewer;

    /// A menu over `fetch` with one command, sent and then left.
    fn left(fetch: &Arc<Fetcher>, writes: &Writes, label: &str) -> Vec<String> {
        let argv: Vec<String> = ["gh", "pr", "review", label].map(String::from).into();
        let item = Item::new(label, "", Act::Run(argv.clone()));
        let mut m = Menu::new("pull request", "#7 Retry on 5xx", vec![item])
            .with_fetch(fetch)
            .marks(writes);
        m.on_action(Action::Activate, 0);
        assert!(m.is_running());
        argv
    }

    /// A screen with nothing on its way, as another tab is.
    fn under() -> Told {
        Told::new(Viewer::from_lines("t", vec!["x".into()], None))
    }

    /// An approval GitHub refused looked like one it took, with its menu gone.
    #[test]
    fn a_command_that_fails_behind_a_closed_menu_is_said() {
        let fetch = Arc::new(Fetcher::new("a/b"));
        let writes = Writes::default();
        let mut under = under();
        assert!(matches!(under.tick(), Tick::Idle));

        left(&fetch, &writes, "Approve");
        // Looked at again soon, or it is said on the next key.
        assert!(matches!(under.tick(), Tick::Wake(d) if d == IN_FLIGHT));
        assert!(!under.footer().contains("Approve"));

        probe::land(|_, _, _| Got::Failed("error: no\nHTTP 422".into()));
        assert!(matches!(under.tick(), Tick::Changed));
        let said = crate::paint::unstyled(&under.footer());
        for part in ["a/b", "Approve", "failed", "#7 Retry on 5xx", "error: no"] {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert!(matches!(under.tick(), Tick::Idle));

        // It stays until it is read, on any screen there is.
        under.on_action(Action::Activate, 0);
        under.focus(0);
        assert!(under.footer().contains("Approve"));
        let mut other = self::under();
        assert!(matches!(other.tick(), Tick::Changed));
        assert!(other.footer().contains("Approve"));

        left(&fetch, &writes, "Close");
        probe::land(|_, _, _| Got::Failed("HTTP 502".into()));
        under.tick();
        assert!(under.footer().contains("Close") && under.footer().contains("1 more"));

        assert!(matches!(under.on_action(Action::Key('r'), 0), Flow::Dirty));
        assert!(!under.footer().contains("failed"));
        assert!(matches!(other.tick(), Tick::Changed));
        assert!(!other.footer().contains("failed"));
    }

    /// Nothing is said of one that worked, of one its own menu told, or of one
    /// that was sent again since.
    #[test]
    fn only_what_nobody_heard_is_said() {
        let fetch = Arc::new(Fetcher::new("a/b"));
        let writes = Writes::default();
        let mut under = under();

        left(&fetch, &writes, "Approve");
        probe::land(|_, _, _| Got::Json(Arc::new(serde_json::Value::Null)));
        assert!(matches!(under.tick(), Tick::Idle));

        let item = Item::new("Close", "", Act::Run(vec!["gh".into(), "close".into()]));
        let mut m = Menu::new("pull request", "#7", vec![item])
            .with_fetch(&fetch)
            .marks(&writes);
        m.on_action(Action::Activate, 0);
        probe::land(|_, _, _| Got::Failed("HTTP 502".into()));
        m.tick();
        drop(m);
        assert!(matches!(under.tick(), Tick::Idle));

        let argv = left(&fetch, &writes, "Approve");
        probe::land(|_, _, _| Got::Failed("HTTP 502".into()));
        under.tick();
        assert!(under.footer().contains("failed"));
        writes.send(&fetch, Req::Exec { argv, dir: None });
        assert!(matches!(under.tick(), Tick::Changed));
        assert!(!under.footer().contains("failed"));
    }

    /// What is kept to be told about a secret is not the secret.
    #[test]
    fn a_secret_is_not_kept_with_its_failure() {
        let fetch = Arc::new(Fetcher::new("a/b"));
        let req = Req::ExecStdin {
            argv: vec!["gh".into(), "secret".into(), "set".into()],
            dir: None,
            stdin: Secret::new("hunter2".into()),
        };
        leave(&fetch, &req, "set TOKEN");
        LEFT.with_borrow(|l| {
            assert!(matches!(&l[0].req, Req::ExecStdin { stdin, .. } if stdin.chars() == 0));
            assert_eq!(l[0].req.key(), req.key());
        });
    }
}
