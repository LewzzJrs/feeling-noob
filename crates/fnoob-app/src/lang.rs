use fnoob_core::settings::Language;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_CACHED: usize = 1024;
const MAX_NESTING: usize = 2;

static INDONESIAN_ON: AtomicBool = AtomicBool::new(false);
static INDONESIAN: LazyLock<Table> = LazyLock::new(|| Table::new(include_str!("../lang/id.txt")));

thread_local! {
    static CACHE: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

struct Pattern {
    parts: Vec<&'static str>,
    target: &'static str,
}

struct Table {
    exact: HashMap<&'static str, &'static str>,
    patterns: Vec<Pattern>,
}

impl Pattern {
    fn capture<'a>(&self, text: &'a str) -> Option<Vec<&'a str>> {
        let (first, rest) = self.parts.split_first()?;
        let (last, middle) = rest.split_last()?;
        let mut text = text.strip_prefix(first)?;
        let mut found = Vec::with_capacity(self.parts.len() - 1);
        for part in middle {
            let (value, after) = text.split_once(part)?;
            found.push(value);
            text = after;
        }
        found.push(text.strip_suffix(last)?);
        Some(found)
    }
}

impl Table {
    fn new(text: &'static str) -> Self {
        let mut exact = HashMap::new();
        let mut patterns = Vec::new();
        for (source, target) in text.lines().filter_map(|l| l.split_once('\t')) {
            if source.contains("{}") {
                patterns.push(Pattern {
                    parts: source.split("{}").collect(),
                    target,
                });
            } else {
                exact.insert(source, target);
            }
        }
        patterns.sort_by_key(|p| std::cmp::Reverse(p.parts.iter().map(|s| s.len()).sum::<usize>()));
        Self { exact, patterns }
    }

    fn whole(&self, text: &str, depth: usize) -> Option<String> {
        if let Some(found) = self.exact.get(text) {
            return Some((*found).to_owned());
        }
        if depth >= MAX_NESTING {
            return None;
        }
        self.patterns.iter().find_map(|pattern| {
            let values = pattern.capture(text)?;
            Some(self.fill(pattern.target, &values, depth))
        })
    }

    fn fill(&self, target: &str, values: &[&str], depth: usize) -> String {
        let mut out = String::new();
        let mut rest = target;
        while let Some((before, after)) = rest.split_once('{') {
            out.push_str(before);
            let Some((slot, tail)) = after.split_once('}') else {
                out.push('{');
                rest = after;
                break;
            };
            let value = slot
                .trim_end_matches('*')
                .parse::<usize>()
                .ok()
                .and_then(|n| values.get(n.checked_sub(1)?));
            if let Some(value) = value {
                let inner = slot
                    .ends_with('*')
                    .then(|| self.whole(value, depth + 1))
                    .flatten();
                out.push_str(inner.as_deref().unwrap_or(value));
            }
            rest = tail;
        }
        out.push_str(rest);
        out
    }
}

pub fn set_language(language: Language) {
    INDONESIAN_ON.store(language == Language::Indonesian, Ordering::Relaxed);
}

pub fn tr(text: &str) -> &str {
    if !INDONESIAN_ON.load(Ordering::Relaxed) {
        return text;
    }
    INDONESIAN.exact.get(text).copied().unwrap_or(text)
}

pub fn trs(text: &str) -> String {
    if !INDONESIAN_ON.load(Ordering::Relaxed) {
        return text.to_owned();
    }
    CACHE.with_borrow_mut(|cache| {
        if let Some(found) = cache.get(text) {
            return found.clone();
        }
        if cache.len() >= MAX_CACHED {
            cache.clear();
        }
        let found = INDONESIAN.whole(text, 0).unwrap_or_else(|| text.to_owned());
        cache.insert(text.to_owned(), found.clone());
        found
    })
}

macro_rules! trf {
    ($($arg:tt)*) => {
        $crate::lang::trs(&format!($($arg)*))
    };
}

pub(crate) use trf;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const SOURCE: &str = include_str!("../lang/id.txt");
    const PLAIN: [&str; 3] = ["tr(", "trf!(", "self.message = Some("];
    const AFTER_UI: [&str; 3] = ["menu_item(", "menu_toggle(", "menu_action("];

    fn literal(text: &str) -> Option<String> {
        let mut chars = text.trim_start().strip_prefix('"')?.chars();
        let mut out = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Some(out),
                '\\' => match chars.next()? {
                    'n' => out.push('\n'),
                    'u' => {
                        let code: String = chars.by_ref().take_while(|c| *c != '}').collect();
                        let code = u32::from_str_radix(code.trim_start_matches('{'), 16).ok()?;
                        out.push(char::from_u32(code)?);
                    }
                    '\n' => {
                        let rest = chars.as_str().trim_start();
                        chars = rest.chars();
                    }
                    other => out.push(other),
                },
                other => out.push(other),
            }
        }
        None
    }

    fn slots_removed(text: &str) -> String {
        let mut out = String::new();
        let mut inside = false;
        for c in text.chars() {
            inside &= c != '}';
            if !inside {
                out.push(c);
            }
            inside |= c == '{';
        }
        out
    }

    fn shown_texts() -> HashSet<String> {
        let mut found = HashSet::new();
        for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
            let path = entry.unwrap().path();
            if path.ends_with("lang.rs") {
                continue;
            }
            let code = std::fs::read_to_string(path).unwrap().replace('\r', "");
            for token in PLAIN {
                for (at, _) in code.match_indices(token) {
                    let rest = code[at + token.len()..].trim_start();
                    let (rest, formatted) = match rest.strip_prefix("format!(") {
                        Some(rest) => (rest, true),
                        None => (rest, token == "trf!("),
                    };
                    found.extend(literal(rest).map(|text| {
                        if formatted {
                            slots_removed(&text)
                        } else {
                            text
                        }
                    }));
                }
            }
            for token in AFTER_UI {
                for (at, _) in code.match_indices(token) {
                    if let Some((_, rest)) = code[at..].split_once(',') {
                        found.extend(literal(rest));
                    }
                }
            }
        }
        found
    }

    #[test]
    fn every_shown_text_has_a_translation() {
        let keys: HashSet<&str> = SOURCE
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|l| l.0)
            .collect();
        let shown = shown_texts();
        assert!(shown.len() > 500, "only {} texts found", shown.len());
        let mut missing: Vec<&String> = shown
            .iter()
            .filter(|t| t.replace("{}", "").chars().any(char::is_alphabetic))
            .filter(|t| !keys.contains(t.as_str()))
            .collect();
        missing.sort();
        assert!(missing.is_empty(), "{missing:#?}");
    }

    #[test]
    fn translations_keep_their_values_and_spaces() {
        let mut seen = HashSet::new();
        for line in SOURCE.lines() {
            let (source, target) = line.split_once('\t').expect(line);
            assert!(seen.insert(source), "twice: {source}");
            assert!(!target.trim().is_empty(), "empty: {source}");
            let count = source.matches("{}").count();
            for slot in 1..=count {
                let plain = target.matches(&format!("{{{slot}}}")).count();
                let nested = target.matches(&format!("{{{slot}*}}")).count();
                assert_eq!(plain + nested, 1, "{source}");
            }
            assert_eq!(target.matches('{').count(), count, "{source}");
            assert_eq!(source.starts_with(' '), target.starts_with(' '), "{source}");
            assert_eq!(source.ends_with(' '), target.ends_with(' '), "{source}");
        }
    }

    #[test]
    fn values_are_filled_in_and_nested_texts_are_translated() {
        let table = Table::new(
            "Save failed: {}\tGagal: {1*}\nno disk\ttidak ada disk\n{} of {} files\t{2} file, {1} jadi",
        );
        let show = |text| table.whole(text, 0);
        assert_eq!(show("no disk").as_deref(), Some("tidak ada disk"));
        assert_eq!(
            show("Save failed: no disk").as_deref(),
            Some("Gagal: tidak ada disk")
        );
        assert_eq!(
            show("Save failed: {odd} name").as_deref(),
            Some("Gagal: {odd} name")
        );
        assert_eq!(show("2 of 5 files").as_deref(), Some("5 file, 2 jadi"));
        assert_eq!(show("Lead vocal"), None);
    }

    #[test]
    fn english_is_shown_unchanged() {
        assert_eq!(tr("Save Project"), "Save Project");
        assert_eq!(trs("Save failed: x"), "Save failed: x");
        assert_eq!(INDONESIAN.exact["Save Project"], "Simpan Proyek");
    }
}
