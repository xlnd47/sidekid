//! What everything on screen needs: the language, and the name of the child.
//!
//! The English text in the code is the key. Other languages live in `lang/<code>/LC_MESSAGES/sidekid-parent.po`,
//! one ordinary gettext file for the Mac app and the pc together. To add a language, copy `nl`, translate it and
//! add it to `LANGUAGES`. A text without a translation simply stays English.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, RwLock};

/// Code, name in the language itself, and the translations.
const LANGUAGES: &[(&str, &str, &str)] =
    &[("en", "English", ""), ("nl", "Nederlands", include_str!("../nl/LC_MESSAGES/sidekid-parent.po"))];

static CHOSEN: AtomicUsize = AtomicUsize::new(0);
static CHILD: RwLock<String> = RwLock::new(String::new());
static TABLES: LazyLock<Vec<HashMap<String, String>>> =
    LazyLock::new(|| LANGUAGES.iter().map(|(_, _, po)| parse(po)).collect());

/// Picks a language by its code. Accepts `nl-BE` and `nl_NL.UTF-8` too; anything unknown becomes English.
pub fn select(code: &str) {
    let short = code.split(['-', '_', '.']).next().unwrap_or("").to_ascii_lowercase();
    CHOSEN.store(LANGUAGES.iter().position(|(c, ..)| *c == short).unwrap_or(0), Ordering::Relaxed);
}

pub fn current() -> &'static str {
    LANGUAGES[CHOSEN.load(Ordering::Relaxed)].0
}

/// Codes and names, for a list to choose from.
pub fn all() -> impl Iterator<Item = (&'static str, &'static str)> {
    LANGUAGES.iter().map(|(code, name, _)| (*code, *name))
}

/// The name of the child, as the parent typed it.
pub fn child() -> String {
    CHILD.read().unwrap().clone()
}

pub fn set_child(name: &str) {
    *CHILD.write().unwrap() = name.trim().into();
}

/// Translates a fixed text, or an English text that arrived as a key.
pub fn tr(text: &'static str) -> &'static str {
    TABLES[CHOSEN.load(Ordering::Relaxed)].get(text).map_or(text, String::as_str)
}

/// Fills in `{}` in order, or `{0}` and `{1}` where a language needs another order.
pub fn fill(text: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let (mut rest, mut next) = (text, 0);
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}').map(|c| open + c) else { break };
        out.push_str(&rest[..open]);
        let which = match &rest[open + 1..close] {
            "" => {
                next += 1;
                Some(next - 1)
            }
            n => n.parse().ok(),
        };
        match which.and_then(|n: usize| args.get(n)) {
            Some(arg) => out.push_str(&arg.to_string()),
            None => out.push_str(&rest[open..=close]),
        }
        rest = &rest[close + 1..];
    }
    out + rest
}

/// `t!("Hello")` or `t!("{} is playing {}", child, game)`: a translated `String`.
#[macro_export]
macro_rules! t {
    ($text:literal) => { $crate::tr($text).to_string() };
    ($text:literal, $($arg:expr),+ $(,)?) => {
        $crate::fill($crate::tr($text), &[$(&$arg as &dyn ::std::fmt::Display),+])
    };
}

/// Reads `msgid` and `msgstr` from a gettext file. Contexts and plurals are not used.
fn parse(po: &str) -> HashMap<String, String> {
    let mut table = HashMap::new();
    let (mut id, mut text, mut in_text) = (String::new(), String::new(), false);
    let mut keep = |id: &mut String, text: &mut String| {
        if !id.is_empty() && !text.is_empty() {
            table.insert(std::mem::take(id), std::mem::take(text));
        }
        id.clear();
        text.clear();
    };
    for line in po.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("msgid ") {
            keep(&mut id, &mut text);
            in_text = false;
            id = unquote(rest);
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            in_text = true;
            text = unquote(rest);
        } else if line.starts_with('"') {
            if in_text { text += &unquote(line) } else { id += &unquote(line) }
        }
    }
    keep(&mut id, &mut text);
    table
}

fn unquote(quoted: &str) -> String {
    let inner = quoted.trim().trim_start_matches('"');
    let inner = inner.strip_suffix('"').unwrap_or(inner);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => {}
            },
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    #[test]
    fn fills_in_order_or_by_number() {
        assert_eq!(fill("{} is playing {}", &[&"Sam", &"Minecraft"]), "Sam is playing Minecraft");
        assert_eq!(fill("{1}: {0} %", &[&20, &"Chrome"]), "Chrome: 20 %");
        assert_eq!(fill("no {such} place {}", &[&1]), "no {such} place 1");
        assert_eq!(fill("half {", &[&1]), "half {");
    }

    #[test]
    fn reads_a_gettext_file() {
        let po = "msgid \"\"\nmsgstr \"Language: nl\\n\"\n\nmsgid \"a \\\"b\\\"\\n\"\n\"c\"\nmsgstr \"\"\n\"een\"\n\" twee\"\n\nmsgid \"empty\"\nmsgstr \"\"\n";
        let t = parse(po);
        assert_eq!(t.get("a \"b\"\nc").map(String::as_str), Some("een twee"));
        assert_eq!(t.len(), 1, "a missing translation stays English");
    }

    #[test]
    fn picks_a_language() {
        for (code, want) in [("nl-BE", 1), ("nl_NL.UTF-8", 1), ("en-GB", 0), ("xx", 0), ("", 0)] {
            let short = code.split(['-', '_', '.']).next().unwrap_or("").to_ascii_lowercase();
            assert_eq!(LANGUAGES.iter().position(|(c, ..)| *c == short).unwrap_or(0), want, "{code}");
        }
    }

    /// Finds the text of every `t!("…")` or `@tr("…")` in a source file.
    fn texts(source: &str, start: &str, found: &mut BTreeSet<String>) {
        for (at, _) in source.match_indices(start) {
            // `format!(` ends in `t!(` too.
            if source[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let rest = source[at + start.len()..].trim_start();
            let Some(mut chars) = rest.strip_prefix('"').map(str::chars) else { continue };
            let mut text = String::new();
            loop {
                match chars.next() {
                    Some('"') | None => break,
                    Some('\\') => match chars.next() {
                        Some('n') => text.push('\n'),
                        // A line that goes on: the spaces in front of the next one do not count.
                        Some('\n') => chars = chars.as_str().trim_start().chars(),
                        Some(c) => text.push(c),
                        None => break,
                    },
                    Some(c) => text.push(c),
                }
            }
            found.insert(text);
        }
    }

    fn walk(dir: &Path, found: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if let Some(ext @ ("rs" | "slint")) = path.extension().and_then(|e| e.to_str()) {
                texts(&std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n"), if ext == "rs" { "t!(" } else { "@tr(" }, found);
            }
        }
    }

    fn holes(text: &str) -> usize {
        text.matches('{').count()
    }

    #[test]
    fn every_text_has_a_translation() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut found = BTreeSet::new();
        for dir in ["proto/src", "files/src", "voice/src", "codec/src", "pc/src", "parent/src", "parent/ui", "phone/core/src"] {
            walk(&root.join(dir), &mut found);
        }
        assert!(found.len() > 100, "only {} texts found", found.len());
        for (code, _, po) in &LANGUAGES[1..] {
            let table = parse(po);
            let missing: Vec<&String> = found.iter().filter(|t| !table.contains_key(*t)).collect();
            assert!(missing.is_empty(), "{code} misses {} texts: {missing:#?}", missing.len());
            let unused: Vec<&String> = table.keys().filter(|t| !found.contains(*t)).collect();
            assert!(unused.is_empty(), "{code} has texts nobody uses: {unused:#?}");
            for (id, text) in &table {
                assert_eq!(holes(id), holes(text), "{code}: other blanks in {id:?}");
            }
        }
    }
}
