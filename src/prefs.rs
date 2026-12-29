//! What does this person want this program to look like?
//!
//! One file, read once at startup and written by the row that changes it, in the
//! user's Settings tab. Nothing in it is about GitHub, so nothing here asks it.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// The key in the file. A name in somebody's file is not renamed.
const AGES: &str = "page_age";

#[cfg(not(test))]
mod held {
    use std::sync::atomic::{AtomicBool, Ordering};
    static AGES: AtomicBool = AtomicBool::new(false);
    pub fn get() -> bool {
        AGES.load(Ordering::Relaxed)
    }
    pub fn set(on: bool) {
        AGES.store(on, Ordering::Relaxed);
    }
}

/// One for each test: they share a process, and one that turns it on would
/// change what the others draw.
#[cfg(test)]
mod held {
    use std::cell::Cell;
    thread_local!(static AGES: Cell<bool> = const { Cell::new(false) });
    pub fn get() -> bool {
        AGES.get()
    }
    pub fn set(on: bool) {
        AGES.set(on);
    }
}

/// Does the corner of every screen say how old the page is (`3s ago`)? Off until
/// somebody turns it on: a page that keeps itself up to date says so by being
/// right, and a count beside it is one more thing that moves.
pub fn ages() -> bool {
    held::get()
}

/// `ages` from here on, in this run only. `set_ages` is the one that lasts.
#[cfg(test)]
pub fn hold_ages(on: bool) {
    held::set(on);
}

/// Take up what the file says. No file, or one that cannot be read, is the
/// defaults: a settings file must not be what stops the program from opening.
pub fn load() {
    held::set(read(&path()).is_ok_and(|v| v[AGES] == json!(true)));
}

/// Turn `ages` on or off, now and for the next run. An error is why it will not
/// be remembered; it holds for this run all the same.
pub fn set_ages(on: bool) -> Result<(), String> {
    held::set(on);
    // The crawl presses every key, and the file is the person's own.
    if cfg!(test) {
        return Ok(());
    }
    write(&path(), AGES, json!(on))
}

/// The file, as a person would write its name.
pub fn shown() -> String {
    crate::index::shown(&path().to_string_lossy())
}

fn path() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config")
        });
    base.join("github-tui").join("settings.json")
}

/// What the file holds, an empty object when there is none.
fn read(path: &Path) -> Result<Value, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
        Err(e) => return Err(e.to_string()),
    };
    match serde_json::from_str(&text) {
        Ok(v @ Value::Object(_)) => Ok(v),
        Ok(_) => Err("it is not a JSON object".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Set one key and leave the others, which a newer version may have written. A
/// file that does not parse is left alone: it is somebody's, with a typo in it.
/// Written in place, not renamed over, so a link into a dotfiles repo stays one.
fn write(path: &Path, key: &str, value: Value) -> Result<(), String> {
    let mut all = read(path)?;
    all[key] = value;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    std::fs::write(path, text + "\n").map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_key_is_set_and_the_rest_of_the_file_is_left() {
        let dir = std::env::temp_dir().join(format!("github-tui-prefs-{}", std::process::id()));
        let file = dir.join("new").join("settings.json");
        assert_eq!(read(&file), Ok(json!({})), "no file is no settings");
        write(&file, AGES, json!(true)).unwrap();
        assert_eq!(read(&file), Ok(json!({ "page_age": true })));

        std::fs::write(&file, r#"{"later": [1], "page_age": true}"#).unwrap();
        write(&file, AGES, json!(false)).unwrap();
        assert_eq!(read(&file), Ok(json!({ "later": [1], "page_age": false })));

        for broken in ["{\"page_age\": tru", "[]", ""] {
            std::fs::write(&file, broken).unwrap();
            assert!(write(&file, AGES, json!(true)).is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
