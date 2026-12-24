//! What do a list's filters and its ticks look like, and what does a key do to them?

/// Run the command that follows once for each number in the first argument,
/// with the number appended, and fail if any of them did.
///
/// `gh pr close`, `reopen` and `edit` take exactly ONE pull request: handed
/// two they refuse both and change nothing. A menu item is one command, so
/// the loop has to be inside it. The numbers arrive as an
/// argument and so does whatever was typed into a field, which is why this
/// must never contain `{}` -- `Menu` fills that in wherever it finds it.
pub(crate) const EACH: &str = r#"s=0; for n in $0; do "$@" "$n" || s=1; done; exit $s"#;

/// One control in the sidebar.
pub(crate) enum Control {
    /// Exactly one of these. Picking collapses, because the question is
    /// answered.
    Pick {
        name: &'static str,
        options: Vec<String>,
        chosen: usize,
    },
    /// Any number. Picking leaves it open, because you are usually choosing
    /// more than one -- which is the interaction the design doc specifies.
    Many {
        name: &'static str,
        options: Vec<String>,
        on: Vec<bool>,
    },
    /// Not a filter: a thing to do.
    Action { name: &'static str },
}

impl Control {
    pub(crate) fn name(&self) -> &str {
        match self {
            Control::Pick { name, .. } | Control::Many { name, .. } | Control::Action { name } => {
                name
            }
        }
    }

    pub(crate) fn len(&self) -> usize {
        match self {
            Control::Pick { options, .. } | Control::Many { options, .. } => options.len(),
            Control::Action { .. } => 0,
        }
    }

    /// What the collapsed row says it is set to.
    pub(crate) fn summary(&self) -> String {
        match self {
            Control::Pick {
                options, chosen, ..
            } => options.get(*chosen).cloned().unwrap_or_default(),
            Control::Many { options, on, .. } => {
                let n = on.iter().filter(|x| **x).count();
                match n {
                    0 => "any".into(),
                    1 => options
                        .iter()
                        .zip(on)
                        .find(|(_, x)| **x)
                        .map(|(o, _)| o.clone())
                        .unwrap_or_default(),
                    // The count rather than the names: five logins do not fit
                    // and the pane is not here to hold them.
                    n => format!("{n} of {}", options.len()),
                }
            }
            // Its name says it all, and the column is as wide as its widest
            // row: whatever this says, the list beside it pays for.
            Control::Action { .. } => String::new(),
        }
    }

    pub(crate) fn picked(&self) -> Vec<&str> {
        match self {
            Control::Many { options, on, .. } => options
                .iter()
                .zip(on)
                .filter(|(_, x)| **x)
                .map(|(o, _)| o.as_str())
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// Which sidebar control, and which option within it.
pub(crate) enum SideAt {
    Head(usize),
    Option(usize, usize),
    Nothing,
}
