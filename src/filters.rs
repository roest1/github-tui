//! What do a list's filters and its ticks look like, and what does a key do to them?
//!
//! The half of a filtered list that is the same whatever is listed: [`Sidebar`]
//! is the column of filters, [`Ticks`] is the set a bulk action works on, and
//! [`each`] is the command one runs. The screen has what is its own: which
//! controls there are, what each does to the list, and which change makes it
//! ask GitHub again.
//!
//! ## Every control is a dropdown, and that is deliberate
//!
//! The mock draws the state toggles, the sort order and the search in a header
//! strip above the list, and the five user/label filters down the side. They
//! are all the same thing: a named thing you open, pick from, and close. So
//! they are all rows in the sidebar, one control per row, and `enter` on a row
//! means exactly one thing.
//!
//! The alternative was a header row holding four controls side by side, which
//! needs column-wise focus inside a row -- a second navigation axis, and the
//! one thing the directional model is built to avoid. Riley's note that the
//! sidebar dropdowns and the main-pane dropdowns are the same kind of thing is
//! what made this the obvious shape.
//!
//! ## The row that counts the ticks
//!
//! It is ALWAYS there, ticked or not. It used to appear with the first tick
//! and go with the last, which moved every item down or up a row under a
//! cursor that stayed where it was -- so the second `space` landed on a
//! different one from the first.

use std::collections::BTreeSet;

use tui_core::{nav::Action, Flow, Row};

use crate::paint::idx;

/// Run the command that follows once for each number in the first argument,
/// with the number appended, and fail if any of them did.
///
/// `gh pr close`, `reopen` and `edit` take exactly ONE pull request: handed
/// two they refuse both and change nothing. A menu item is one command, so
/// the loop has to be inside it. The numbers arrive as an
/// argument and so does whatever was typed into a field, which is why this
/// must never contain `{}` -- `Menu` fills that in wherever it finds it.
pub(crate) const EACH: &str = r#"s=0; for n in $0; do "$@" "$n" || s=1; done; exit $s"#;

/// The command that runs `cmd` once for each of `numbers`, in that order, with
/// the number as its last argument.
pub(crate) fn each(numbers: &[u64], cmd: &[&str]) -> Vec<String> {
    let numbers: Vec<String> = numbers.iter().map(u64::to_string).collect();
    let mut argv = vec![
        "sh".to_string(),
        "-c".into(),
        EACH.into(),
        numbers.join(" "),
    ];
    argv.extend(cmd.iter().map(|s| s.to_string()));
    argv
}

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
    /// The first option is the one chosen to begin with.
    pub(crate) fn pick(name: &'static str, options: &[&str]) -> Self {
        Control::Pick {
            name,
            options: options.iter().map(|o| o.to_string()).collect(),
            chosen: 0,
        }
    }

    /// Empty until [`Sidebar::learn`] has something to offer.
    pub(crate) fn many(name: &'static str) -> Self {
        Control::Many {
            name,
            options: Vec::new(),
            on: Vec::new(),
        }
    }

    fn name(&self) -> &str {
        match self {
            Control::Pick { name, .. } | Control::Many { name, .. } | Control::Action { name } => {
                name
            }
        }
    }

    fn len(&self) -> usize {
        match self {
            Control::Pick { options, .. } | Control::Many { options, .. } => options.len(),
            Control::Action { .. } => 0,
        }
    }

    /// What the collapsed row says it is set to.
    fn summary(&self) -> String {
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

    /// The names ticked in a `Many`, in the order they are offered. Empty means
    /// it narrows nothing.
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
enum SideAt {
    Head(usize),
    Option(usize, usize),
    Nothing,
}

/// What a key in the sidebar came to.
pub(crate) enum Pressed {
    /// It opened or closed a dropdown, or did nothing. This is the screen's
    /// answer to the app.
    Flow(Flow),
    /// `enter` on the control that is a thing to do.
    Run,
    /// The control at this index is set to something else. The screen puts its
    /// list right, then gives the app the flow that comes with it.
    Set(usize, Flow),
}

/// The column of filters: the controls in the order they are drawn, and which
/// of them are open.
///
/// A control is known by its index, so a screen names its own with constants.
pub(crate) struct Sidebar {
    pub(crate) controls: Vec<Control>,
    pub(crate) open: Vec<bool>,
    /// The row to put the cursor on after a dropdown closes from one of its
    /// own options. Set for the one `Flow::Retarget` that needs it.
    land: Option<usize>,
}

impl Sidebar {
    /// Every dropdown starts closed.
    pub(crate) fn new(controls: Vec<Control>) -> Self {
        Self {
            open: vec![false; controls.len()],
            controls,
            land: None,
        }
    }

    /// The position of what a `Pick` is set to, and 0 for any other control.
    pub(crate) fn chosen(&self, control: usize) -> usize {
        match &self.controls[control] {
            Control::Pick { chosen, .. } => *chosen,
            _ => 0,
        }
    }

    /// The name of what a `Pick` is set to, and empty for any other control.
    pub(crate) fn value(&self, control: usize) -> &str {
        match &self.controls[control] {
            Control::Pick {
                options, chosen, ..
            } => options[*chosen].as_str(),
            _ => "",
        }
    }

    /// Set a `Pick` from somewhere other than its own row.
    pub(crate) fn choose(&mut self, control: usize, option: usize) {
        if let Control::Pick { chosen, .. } = &mut self.controls[control] {
            *chosen = option;
        }
    }

    /// Untick every option of every `Many`, so that they hide nothing.
    pub(crate) fn clear(&mut self) {
        for ctl in &mut self.controls {
            if let Control::Many { on, .. } = ctl {
                on.fill(false);
            }
        }
    }

    /// Give a `Many` the options the list has now.
    ///
    /// Selections are kept by NAME across a refresh: the option list can grow,
    /// and re-indexing a `Vec<bool>` would silently move a tick onto someone
    /// else.
    ///
    /// One that is open is left alone: the list is read again with nobody asking,
    /// and an option that came in above the cursor put it on somebody else. So
    /// the screen has to call this again after a key in the sidebar.
    pub(crate) fn learn(&mut self, control: usize, now: Vec<String>) {
        if self.open[control] {
            return;
        }
        if let Control::Many { options, on, .. } = &mut self.controls[control] {
            *on = now
                .iter()
                .map(|o| options.iter().zip(&*on).any(|(was, on)| *on && was == o))
                .collect();
            *options = now;
        }
    }

    pub(crate) fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (c, ctl) in self.controls.iter().enumerate() {
            let mut head = Row::leaf(ctl.name());
            if ctl.len() > 0 {
                head.group = true;
                head.expanded = self.open[c];
            }
            rows.push(match ctl {
                Control::Action { .. } => head,
                _ => head.detail(ctl.summary()),
            });
            if !self.open[c] {
                continue;
            }
            match ctl {
                Control::Pick {
                    options, chosen, ..
                } => {
                    for (o, opt) in options.iter().enumerate() {
                        let mut r = Row::leaf(opt);
                        r.depth = 1;
                        if o == *chosen {
                            r = r.badged("\u{25cf}", idx::GRN);
                        }
                        rows.push(r);
                    }
                }
                Control::Many { options, on, .. } => {
                    for (o, opt) in options.iter().enumerate() {
                        let mut r = Row::leaf(opt);
                        r.depth = 1;
                        if on[o] {
                            r = r.badged("\u{2713}", idx::GRN);
                        }
                        rows.push(r);
                    }
                }
                Control::Action { .. } => {}
            }
        }
        rows
    }

    /// The sidebar row a control's own heading is on.
    fn head_row(&self, control: usize) -> usize {
        (0..control)
            .map(|c| {
                1 + if self.open[c] {
                    self.controls[c].len()
                } else {
                    0
                }
            })
            .sum()
    }

    /// Close a dropdown from one of its options, and take the cursor to its
    /// heading. Every row below a closing dropdown moves up, so a cursor left
    /// at the same number was on some other control.
    fn close_from_inside(&mut self, control: usize) -> Flow {
        self.open[control] = false;
        self.land = Some(self.head_row(control));
        Flow::Retarget
    }

    fn at(&self, sel: usize) -> SideAt {
        let mut row = 0;
        for (c, ctl) in self.controls.iter().enumerate() {
            if sel == row {
                return SideAt::Head(c);
            }
            row += 1;
            if self.open[c] {
                for o in 0..ctl.len() {
                    if sel == row {
                        return SideAt::Option(c, o);
                    }
                    row += 1;
                }
            }
        }
        SideAt::Nothing
    }

    /// Where the cursor goes after a `Flow::Retarget` from here, if that was
    /// what the last key came to.
    pub(crate) fn land(&self) -> Option<usize> {
        self.land
    }

    /// The next `Retarget` is about the list. `land` is still set from the last
    /// dropdown that closed, and the cursor may have moved on since.
    pub(crate) fn stay(&mut self) {
        self.land = None;
    }

    pub(crate) fn on_action(&mut self, action: Action, sel: usize) -> Pressed {
        // Wherever the last closing dropdown sent the cursor, it has been.
        self.land = None;
        Pressed::Flow(match (action, self.at(sel)) {
            // `l` opens a closed control, and CROSSES to the list once there
            // is nothing left to open -- the edge rule, applied to a column
            // where every row is a dropdown. Without the second half `l` just
            // toggled dropdowns forever and the list was unreachable from
            // here, which is the opposite of navigating freely.
            //
            // Opening is ALL `l` does. It shared an arm with `enter`, so on
            // the action row it ran `gh pr create` -- a key for moving right
            // that started a pull request.
            (Action::Open, SideAt::Head(c)) if !self.open[c] && self.controls[c].len() > 0 => {
                self.open[c] = true;
                Flow::Dirty
            }
            (Action::Open, _) => Flow::Continue,
            (Action::Activate, SideAt::Head(c)) => {
                if let Control::Action { .. } = self.controls[c] {
                    return Pressed::Run;
                }
                // A dropdown with nothing in it has nothing to open.
                if self.controls[c].len() == 0 {
                    return Pressed::Flow(Flow::Continue);
                }
                self.open[c] = !self.open[c];
                Flow::Dirty
            }
            (Action::Close, SideAt::Head(c)) => {
                self.open[c] = false;
                Flow::Dirty
            }
            // `h` on an option closes the control it belongs to, leaving the
            // cursor on its row. The design doc describes left-then-enter to
            // get the same place; one key is the same end state and matches
            // what `h` already means on a step row.
            (Action::Close, SideAt::Option(c, _)) => self.close_from_inside(c),
            (Action::Activate, SideAt::Option(c, o)) => {
                let mut flow = Flow::Dirty;
                match &mut self.controls[c] {
                    Control::Pick { chosen, .. } => {
                        *chosen = o;
                        // Answered, so it closes.
                        flow = self.close_from_inside(c);
                    }
                    Control::Many { on, .. } => on[o] = !on[o],
                    Control::Action { .. } => {}
                }
                return Pressed::Set(c, flow);
            }
            _ => Flow::Continue,
        })
    }
}

/// What is ticked, by NUMBER, so a refresh cannot silently move the selection
/// onto different rows.
///
/// The screen passes the numbers its filters left, in the order they are
/// shown, to every question whose answer depends on them.
#[derive(Default)]
pub(crate) struct Ticks {
    /// Hidden ones included: a filter can hide a ticked one without unticking
    /// it, so what a bulk action touches is `picked`, never this.
    pub(crate) ticked: BTreeSet<u64>,
    /// The numbers `/` has left, when it has something to look for.
    left: Option<BTreeSet<u64>>,
}

impl Ticks {
    pub(crate) fn toggle(&mut self, number: u64) {
        if !self.ticked.remove(&number) {
            self.ticked.insert(number);
        }
    }

    /// Everything on show, or nothing at all once everything on show already
    /// is. Compared as SETS: a filter can leave as many ticks hidden as there
    /// are rows showing, and counting them called that "all ticked" and
    /// cleared instead.
    pub(crate) fn toggle_all(&mut self, shown: &[u64]) {
        let shown: BTreeSet<u64> = self.on_show(shown).collect();
        if shown.is_subset(&self.ticked) {
            self.ticked.clear();
        } else {
            self.ticked.extend(shown);
        }
    }

    /// Hidden ticks included, or "none ticked" would leave some armed behind a
    /// filter.
    pub(crate) fn clear(&mut self) {
        self.ticked.clear();
    }

    /// Drop the ticks of what is no longer listed. One that was merged or
    /// closed since is no longer here to be seen, and a tick nobody can see
    /// would still have been sent to the next bulk action.
    pub(crate) fn keep(&mut self, listed: impl Fn(u64) -> bool) {
        self.ticked.retain(|n| listed(*n));
    }

    /// Take the numbers `/` has left, or `None` when it looks for nothing.
    /// True when that is not what it was.
    ///
    /// `a` ticked all fifty over a list `/` had narrowed to one, and the menu
    /// behind it would have closed them. So what `/` hides is hidden from the
    /// count, from `a` and from a bulk action, as what the sidebar hides is.
    pub(crate) fn narrow(&mut self, left: Option<BTreeSet<u64>>) -> bool {
        let moved = left != self.left;
        self.left = left;
        moved
    }

    /// The ones that can be seen: past the sidebar, and past `/`.
    fn on_show<'a>(&'a self, shown: &'a [u64]) -> impl Iterator<Item = u64> + 'a {
        shown
            .iter()
            .copied()
            .filter(|n| self.left.as_ref().is_none_or(|left| left.contains(n)))
    }

    /// The ticked ones a bulk action would touch: the ones on show, in the
    /// order they are shown.
    ///
    /// Not `ticked` itself. "Close all" must mean all of what the row above
    /// the list counted, not that plus some nobody can see.
    pub(crate) fn picked(&self, shown: &[u64]) -> Vec<u64> {
        self.on_show(shown)
            .filter(|n| self.ticked.contains(n))
            .collect()
    }

    /// The box drawn in front of one item.
    pub(crate) fn mark(&self, number: u64) -> &'static str {
        ticked_box(self.ticked.contains(&number))
    }

    /// The counting row, drawn whether or not anything is ticked so that
    /// ticking never moves an item to a different row. With nothing ticked it
    /// is a line of text the cursor passes over.
    ///
    /// A `group` in both states, and never open, because that is the one kind
    /// of row `/` always keeps: one that came and went with what was typed
    /// would shift the rows under the cursor all over again.
    ///
    /// `cut` is what to say about a list that is not the whole of it.
    /// Everything here narrows the ones that were asked for, so an older one is
    /// not found and nothing else would say why.
    pub(crate) fn row(&self, shown: &[u64], cut: Option<&str>) -> Row {
        let picked = self.picked(shown).len();
        let hidden = self.ticked.len() - picked;
        let mut head = Row::leaf(format!(
            "{} {picked} of {} ticked",
            ticked_box(picked > 0),
            self.on_show(shown).count()
        ));
        head.group = true;
        head.selectable = picked > 0;
        let mut says = if picked > 0 {
            "enter for what to do with them".to_string()
        } else {
            "space ticks one \u{b7} a ticks all".to_string()
        };
        // A filter can hide a ticked one. It stays ticked and no bulk action
        // touches it, and both of those are worth one clause.
        if hidden > 0 {
            says.push_str(&format!(" \u{b7} {hidden} more hidden by the filters"));
        }
        if let Some(cut) = cut {
            says.push_str(&format!(" \u{b7} {cut}"));
        }
        head.detail(says)
    }
}

fn ticked_box(ticked: bool) -> &'static str {
    if ticked {
        "\u{25a3}"
    } else {
        "\u{25a1}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: usize = 0;
    const PEOPLE: usize = 1;
    const RUN: usize = 2;

    /// One control of each kind.
    fn sidebar() -> Sidebar {
        let mut s = Sidebar::new(vec![
            Control::pick("state", &["open", "closed"]),
            Control::many("created by"),
            Control::Action { name: "new" },
        ]);
        s.learn(PEOPLE, vec!["me".into(), "someone".into()]);
        s
    }

    /// Open a dropdown and press enter on one of its options.
    fn pick(s: &mut Sidebar, control: usize, option: &str) -> Pressed {
        s.open[control] = true;
        let row = s
            .rows()
            .iter()
            .position(|r| r.label == option)
            .unwrap_or_else(|| panic!("no option {option}"));
        s.on_action(Action::Activate, row)
    }

    /// The invariant every tree here carries, with the dropdowns open and with
    /// them closed.
    #[test]
    fn the_sidebar_walk_matches_its_rows() {
        let mut s = sidebar();
        for (open, want) in [(true, 7), (false, 3)] {
            s.open.fill(open);
            let rows = s.rows();
            assert_eq!(rows.len(), want);
            for (i, row) in rows.iter().enumerate() {
                match s.at(i) {
                    SideAt::Head(c) => assert_eq!(row.label, s.controls[c].name()),
                    SideAt::Option(c, o) => match &s.controls[c] {
                        Control::Pick { options, .. } | Control::Many { options, .. } => {
                            assert_eq!(row.label, options[o])
                        }
                        Control::Action { .. } => panic!("an action has no options"),
                    },
                    SideAt::Nothing => {
                        panic!("sidebar row {i} ({}) resolves to nothing", row.label)
                    }
                }
            }
            assert!(matches!(s.at(rows.len()), SideAt::Nothing), "past the end");
        }
    }

    /// Picking from a single-select answers the question, so it closes and the
    /// cursor goes to its heading. A multi-select stays open because you are
    /// usually choosing several.
    #[test]
    fn a_pick_closes_and_a_multi_select_stays_open() {
        let mut s = sidebar();
        assert!(matches!(
            pick(&mut s, STATE, "closed"),
            Pressed::Set(STATE, Flow::Retarget)
        ));
        assert!(!s.open[STATE], "a single-select stayed open");
        assert_eq!((s.value(STATE), s.land()), ("closed", Some(0)));

        assert!(matches!(
            pick(&mut s, PEOPLE, "someone"),
            Pressed::Set(PEOPLE, Flow::Dirty)
        ));
        assert!(s.open[PEOPLE], "a multi-select closed after one pick");
        assert_eq!(s.controls[PEOPLE].picked(), vec!["someone"]);
        assert_eq!(s.land(), None, "sent to where the last one closed");
    }

    /// Only `enter` runs the action row. `l` is for moving right.
    #[test]
    fn only_enter_runs_the_action() {
        let mut s = sidebar();
        assert!(matches!(
            s.on_action(Action::Open, RUN),
            Pressed::Flow(Flow::Continue)
        ));
        assert!(matches!(s.on_action(Action::Activate, RUN), Pressed::Run));
    }

    /// A selection kept by name survives the option list growing, which a
    /// `Vec<bool>` indexed by position would not.
    #[test]
    fn a_selection_survives_a_new_option_appearing() {
        let mut s = sidebar();
        pick(&mut s, PEOPLE, "someone");
        s.learn(PEOPLE, vec!["me".into(), "aaa".into(), "someone".into()]);
        assert_eq!(s.controls[PEOPLE].picked(), vec!["someone"]);
    }

    /// `a` ticks everything shown and untick-alls when everything already is.
    #[test]
    fn a_ticks_all_of_what_is_shown() {
        let mut t = Ticks::default();
        t.toggle_all(&[70, 69, 68]);
        assert_eq!(t.ticked.len(), 3);
        t.toggle_all(&[70, 69, 68]);
        assert!(t.ticked.is_empty());
    }

    /// `a` asks whether everything on show is ticked, not whether as many
    /// are ticked as are on show -- those differ as soon as a filter hides a
    /// tick.
    #[test]
    fn a_compares_what_is_ticked_with_what_is_shown() {
        let mut t = Ticks::default();
        t.toggle(68);
        // One ticked, one shown, and they are not the same one.
        t.toggle_all(&[69]);
        assert!(t.ticked.contains(&69), "a cleared instead of ticking #69");
        // Now everything on show is ticked, so `a` clears -- all of it,
        // rather than leave a tick armed behind the filter.
        t.toggle_all(&[69]);
        assert!(t.ticked.is_empty());
    }

    /// One that fails does not stop the rest, and is not forgotten by the time
    /// the last one succeeds.
    #[test]
    fn a_loop_goes_on_past_a_failure_and_reports_it() {
        assert!(!EACH.contains("{}"), "the menu would type into the script");
        // `test 2 -eq N`, and says so on the way.
        let argv = each(&[1, 2], &["sh", "-c", "echo $1; test 2 -eq $1", "each"]);
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .expect("sh runs");
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n2\n");
    }
}
