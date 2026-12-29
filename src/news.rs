//! What did a command just make true, before GitHub says so itself?
//!
//! `gh` answers a merge once it has happened, and the next read can still be
//! from before it. Shown as read, a merged pull request was open for another
//! moment, which looks like a key that did nothing and is pressed again. So
//! what the command says about it is laid over what was read, for `HOLD` at
//! most.
//!
//! Read off the command and not said by each screen, so a menu, the merge
//! screen and a bulk action cannot differ about what a `gh pr close` does.

use std::time::Duration;

use crate::filters::EACH;
use crate::gh::Req;
use crate::pull::{Auto, Pull, State};

/// How long a command is believed over what is read. GitHub's answers agree
/// within a second or two; one that still does not is right, as for a merge
/// that went into a queue, which `gh` calls a success too.
pub const HOLD: Duration = Duration::from_secs(10);

/// What is true of one pull request now. `None` for what the command left alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct News {
    pub state: Option<State>,
    pub draft: Option<bool>,
    /// The method it merges by when it is ready, or that it no longer does.
    pub auto: Option<Option<String>>,
}

impl News {
    /// `later` came after this.
    pub fn then(&mut self, later: News) {
        self.state = later.state.or(self.state);
        self.draft = later.draft.or(self.draft);
        self.auto = later.auto.or(self.auto.take());
    }

    /// Lay it over what was read. True when that said something else.
    pub fn over(&self, p: &mut Pull) -> bool {
        let read = p.clone();
        // Whether it can merge was said about what it was.
        let unsaid = |p: &mut Pull| {
            p.mergeable = "UNKNOWN".into();
            p.merge_state = "UNKNOWN".into();
        };
        if let Some(state) = self.state.filter(|s| *s != p.state) {
            p.state = state;
            unsaid(p);
        }
        if let Some(draft) = self.draft.filter(|d| *d != p.draft) {
            p.draft = draft;
            unsaid(p);
        }
        match &self.auto {
            Some(Some(method)) if p.auto.is_none() => {
                p.auto = Some(Auto {
                    method: method.clone(),
                    by: String::new(),
                });
                (p.can_auto, p.can_stop_auto) = (false, true);
            }
            Some(None) if p.auto.is_some() => {
                p.auto = None;
                (p.can_auto, p.can_stop_auto) = (true, false);
            }
            _ => {}
        }
        *p != read
    }
}

/// A command about pull requests: which, what it does while it is out, and
/// what is true once it has worked. `None` for any other command, and for one
/// that changes nothing this has a word for.
pub struct About {
    pub numbers: Vec<u64>,
    pub doing: &'static str,
    pub news: News,
}

pub fn about(req: &Req) -> Option<About> {
    let words: Vec<&str> = match req {
        Req::Do { args } => args.iter().map(String::as_str).collect(),
        Req::Exec { argv, .. } => argv.iter().map(String::as_str).collect(),
        _ => return None,
    };
    let (many, rest) = match words.as_slice() {
        ["sh", "-c", script, numbers, "gh", rest @ ..] if *script == EACH => (Some(*numbers), rest),
        ["gh", rest @ ..] => (None, rest),
        rest => (None, rest),
    };
    let ["pr", verb, rest @ ..] = rest else {
        return None;
    };
    let numbers = many.or(rest.first().copied())?;
    let numbers: Vec<u64> = numbers
        .split(' ')
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    let has = |flag| rest.contains(&flag);
    let state = |state| News {
        state: Some(state),
        ..News::default()
    };
    let auto = |on: Option<&str>| News {
        auto: Some(on.map(str::to_string)),
        ..News::default()
    };
    let draft = |draft| News {
        draft: Some(draft),
        ..News::default()
    };
    let (doing, news) = match *verb {
        "merge" if has("--disable-auto") => ("stopping\u{2026}", auto(None)),
        "merge" if has("--auto") => {
            let method = ["squash", "rebase", "merge"]
                .into_iter()
                .find(|m| rest.iter().any(|w| w.strip_prefix("--") == Some(m)));
            ("turning on\u{2026}", auto(method.or(Some("merge"))))
        }
        "merge" => ("merging\u{2026}", state(State::Merged)),
        "close" => ("closing\u{2026}", state(State::Closed)),
        "reopen" => ("reopening\u{2026}", state(State::Open)),
        "ready" if has("--undo") => ("marking draft\u{2026}", draft(true)),
        "ready" => ("marking ready\u{2026}", draft(false)),
        "update-branch" => ("updating\u{2026}", News::default()),
        _ => return None,
    };
    Some(About {
        numbers,
        doing,
        news,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec(words: &[&str]) -> Req {
        Req::Exec {
            argv: words.iter().map(|w| w.to_string()).collect(),
            dir: None,
        }
    }

    #[test]
    fn a_command_says_what_it_makes_true() {
        let said = |words: &[&str]| about(&exec(words)).map(|a| (a.numbers, a.news));
        let state = |s| News {
            state: Some(s),
            ..News::default()
        };
        assert_eq!(
            said(&["gh", "pr", "close", "7", "--repo", "a/b"]),
            Some((vec![7], state(State::Closed)))
        );
        let all = crate::filters::each(&[7, 9], &["gh", "pr", "reopen", "--repo", "a/b"]);
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        assert_eq!(said(&all), Some((vec![7, 9], state(State::Open))));
        // Not merged: it waits.
        let (_, news) = said(&["gh", "pr", "merge", "7", "--squash", "--auto"]).unwrap();
        assert_eq!(
            (news.state, news.auto),
            (None, Some(Some("squash".to_string())))
        );
        for other in [
            &["gh", "pr", "comment", "7", "--body", "close"][..],
            &["gh", "secret", "set", "X"],
            &["git", "push"],
        ] {
            assert_eq!(said(other), None, "{other:?}");
        }
    }
}
