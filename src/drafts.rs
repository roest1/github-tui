//! What was typed and GitHub does not have yet.
//!
//! Kept by the screen UNDER the one it was typed in. `-` and `esc` close a
//! screen without asking it, so a form that held its own text lost all of it to
//! the `esc` that its prompt had just said would cancel.
//!
//! A draft goes when GitHub has it, and that is asked of the fetcher rather
//! than told by the screen that sent it: that one can be closed by then too.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::gh::{Fetcher, Got, Req};

/// The fields that were filled in, by name.
pub(crate) type Fields = HashMap<&'static str, String>;

#[derive(Default)]
struct Draft {
    fields: Fields,
    /// The command carrying it, once there is one.
    sent: Option<(Arc<Fetcher>, Req)>,
}

/// Shared between a screen and whatever it pushes. Part of `menu::Writes`,
/// which is handed to exactly those.
#[derive(Clone, Default)]
pub(crate) struct Drafts(Rc<RefCell<HashMap<String, Draft>>>);

impl Drafts {
    /// Keep `fields` as what there is under `key`. Text that changed after it
    /// was sent is text GitHub does not have.
    pub(crate) fn keep(&self, key: &str, fields: Fields) {
        let draft = Draft { fields, sent: None };
        self.0.borrow_mut().insert(key.to_string(), draft);
    }

    /// What is kept under `key`, unless it has arrived since.
    pub(crate) fn get(&self, key: &str) -> Option<Fields> {
        let mut all = self.0.borrow_mut();
        let draft = all.get_mut(key)?;
        let answer = draft.sent.as_ref().map(|(fetch, req)| fetch.get(req));
        match answer {
            None | Some(None | Some(Got::Pending)) => {}
            Some(Some(Got::Failed(_) | Got::Denied(_))) => draft.sent = None,
            Some(Some(_)) => {
                all.remove(key);
                return None;
            }
        }
        Some(draft.fields.clone())
    }

    /// `req` is taking what is under `key` to GitHub.
    pub(crate) fn sent(&self, key: &str, fetch: &Arc<Fetcher>, req: &Req) {
        if let Some(draft) = self.0.borrow_mut().get_mut(key) {
            draft.sent = Some((Arc::clone(fetch), req.clone()));
        }
    }

    /// The command taking it there, while that is still out.
    pub(crate) fn sending(&self, key: &str) -> Option<Req> {
        self.get(key)?;
        let all = self.0.borrow();
        all.get(key)?.sent.as_ref().map(|(_, req)| req.clone())
    }

    pub(crate) fn forget(&self, key: &str) {
        self.0.borrow_mut().remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gone once it has arrived, with nobody there to say so; kept while it is
    /// on its way, when it failed, and when it was changed after it was sent.
    #[test]
    fn a_draft_is_kept_until_github_has_it() {
        let fetch = Arc::new(Fetcher::new("a/b"));
        let drafts = Drafts::default();
        let text = |t: &str| Fields::from([("text", t.to_string())]);
        let req = Req::Exec {
            argv: vec!["gh".into()],
            dir: None,
        };
        let send = || {
            fetch.send(req.clone());
            drafts.sent("k", &fetch, &req);
        };
        let done = || Got::Json(Arc::new(serde_json::Value::Null));

        drafts.keep("k", text("one"));
        assert!(drafts.sending("k").is_none());
        send();
        assert_eq!(drafts.get("k"), Some(text("one")));
        assert!(drafts.sending("k").is_some());

        crate::gh::probe::land(|_, _, _| Got::Failed("HTTP 502".into()));
        assert_eq!(drafts.get("k"), Some(text("one")));
        assert!(drafts.sending("k").is_none());

        send();
        drafts.keep("k", text("two"));
        crate::gh::probe::land(|_, _, _| done());
        assert_eq!(drafts.get("k"), Some(text("two")));

        send();
        crate::gh::probe::land(|_, _, _| done());
        assert_eq!(drafts.get("k"), None);
    }
}
