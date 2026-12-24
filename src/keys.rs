//! Which words in a footer are keys?
//!
//! A screen says so itself, one `FooterItem` a key (`Screen::footer_items`), and tui-core
//! draws the key bright and what it does quiet. `Screen::footer` is still asked for, by the
//! tests and by tui-core for a screen that names no items, so here it is those same items as
//! one string: written out twice, the two would come to differ.

use tui_core::{FooterItem, Screen};

/// Between two items, as tui-core puts it.
const DOT: &str = " \u{b7} ";

/// `press` and what it does.
pub(crate) fn key(press: &str, does: impl Into<String>) -> FooterItem {
    FooterItem::new(press, does)
}

/// Words that name no key to press: a notice, an error, how a command went. `any other key`
/// is one too: beside a `y` that is waited on, the `y` alone should stand out.
pub(crate) fn note(text: impl Into<String>) -> FooterItem {
    FooterItem::note(text)
}

/// A screen's items as `Screen::footer` says them.
pub(crate) fn said(screen: &dyn Screen) -> String {
    let items = screen.footer_items().unwrap_or_default();
    let said: Vec<String> = items
        .iter()
        .map(|item| match item.key.as_str() {
            "" => item.label.clone(),
            key => format!("{key} {}", item.label),
        })
        .collect();
    said.join(DOT)
}
