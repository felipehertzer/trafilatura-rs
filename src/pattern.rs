//! A compiled regular expression: the `regex` crate, or `fancy-regex` for the patterns that need
//! a lookaround or a backreference.
//!
//! The patterns keep the meaning they were written with: a word character (`\w`) is a letter, a
//! number or the underscore, not a combining mark or a joiner as in the `regex` crate, and a word
//! boundary (`\b`) is one between such characters and others (then a lookaround); a space
//! (`\s`) is also an information separator (U+001C to U+001F); and in brackets, `[`, `&&` and
//! `~~` are characters, not the `regex` crate's nested classes and set operations.

use std::borrow::Cow;
use std::fmt::Write;

const WORD: &str = r"\p{L}\p{N}_";
const SPACE: &str = r"\s\x1C-\x1F";

/// The source in the `regex` crate's syntax, with the classes' meaning kept (see the module).
fn translate(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::with_capacity(source.len() + 16);
    let mut in_class = false;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        let next = chars.get(index + 1).copied();
        if ch == '\\'
            && let Some(escaped) = next
        {
            match (escaped, in_class) {
                ('w', false) => _ = write!(out, "[{WORD}]"),
                ('w', true) => out.push_str(WORD),
                ('W', _) => _ = write!(out, "[^{WORD}]"),
                ('s', false) => _ = write!(out, "[{SPACE}]"),
                ('s', true) => out.push_str(SPACE),
                ('S', _) => _ = write!(out, "[^{SPACE}]"),
                ('b', false) => _ = write!(out, "(?:(?<=[{WORD}])(?![{WORD}])|(?<![{WORD}])(?=[{WORD}]))"),
                ('B', false) => _ = write!(out, "(?:(?<=[{WORD}])(?=[{WORD}])|(?<![{WORD}])(?![{WORD}]))"),
                _ => {
                    out.push(ch);
                    out.push(escaped);
                }
            }
            index += 2;
            continue;
        }
        if in_class {
            match ch {
                ']' => {
                    in_class = false;
                    out.push(ch);
                }
                '[' | '&' | '~' => {
                    out.push('\\');
                    out.push(ch);
                }
                '-' if next == Some('-') => out.push_str("\\-"),
                _ => out.push(ch),
            }
            index += 1;
            continue;
        }
        out.push(ch);
        index += 1;
        if ch == '[' {
            in_class = true;
            // A `]` first in the brackets (after a `^`) is a character.
            if chars.get(index) == Some(&'^') {
                out.push('^');
                index += 1;
            }
            if chars.get(index) == Some(&']') {
                out.push_str("\\]");
                index += 1;
            }
        }
    }
    out
}

#[derive(Debug)]
pub enum Pattern {
    Plain(regex::Regex),
    Fancy(fancy_regex::Regex),
}

impl Pattern {
    /// Compile `source`; `ignore_case` as the `i` flag.
    pub fn new(source: &str, ignore_case: bool) -> Result<Pattern, String> {
        let translated = translate(source);
        let flagged = if ignore_case { format!("(?i){translated}") } else { translated };
        match regex::Regex::new(&flagged) {
            Ok(plain) => Ok(Pattern::Plain(plain)),
            // Python's `re` sets no limit on backtracking: a lookaround searched along a long text (a whole page)
            // runs to its end here too, instead of stopping at fancy-regex's default limit as if nothing matched.
            Err(_) => fancy_regex::RegexBuilder::new(&flagged)
                .backtrack_limit(usize::MAX)
                .build()
                .map(Pattern::Fancy)
                .map_err(|error| format!("{source}: {error}")),
        }
    }

    /// For the crate's own patterns, which are known to compile.
    pub fn compiled(source: &str) -> Pattern {
        Pattern::new(source, false).expect("a valid pattern")
    }

    pub fn compiled_i(source: &str) -> Pattern {
        Pattern::new(source, true).expect("a valid pattern")
    }

    /// A pattern that must match the whole text (as `fullmatch`).
    pub fn whole(source: &str, ignore_case: bool) -> Pattern {
        Pattern::new(&format!(r"\A(?:{source})\z"), ignore_case).expect("a valid pattern")
    }

    /// Whether the pattern matches anywhere in `text`.
    pub fn is_match(&self, text: &str) -> bool {
        match self {
            Pattern::Plain(plain) => plain.is_match(text),
            Pattern::Fancy(fancy) => fancy.is_match(text).unwrap_or(false),
        }
    }

    /// Whether the pattern matches at the start of `text`.
    pub fn matches_start(&self, text: &str) -> bool {
        self.find_at_start(text).is_some()
    }

    fn find_at_start(&self, text: &str) -> Option<(usize, usize)> {
        match self {
            Pattern::Plain(plain) => plain.find(text).filter(|found| found.start() == 0).map(|found| (0, found.end())),
            Pattern::Fancy(fancy) => {
                fancy.find(text).ok().flatten().filter(|found| found.start() == 0).map(|found| (0, found.end()))
            }
        }
    }

    /// The first match: its start and end byte offsets.
    pub fn find(&self, text: &str) -> Option<(usize, usize)> {
        match self {
            Pattern::Plain(plain) => plain.find(text).map(|found| (found.start(), found.end())),
            Pattern::Fancy(fancy) => fancy.find(text).ok().flatten().map(|found| (found.start(), found.end())),
        }
    }

    /// Every capture group of the first match (group 0 first); None for a group that took no part.
    pub fn captures(&self, text: &str) -> Option<Vec<Option<(usize, usize)>>> {
        match self {
            Pattern::Plain(plain) => plain
                .captures(text)
                .map(|found| found.iter().map(|group| group.map(|group| (group.start(), group.end()))).collect()),
            Pattern::Fancy(fancy) => fancy
                .captures(text)
                .ok()
                .flatten()
                .map(|found| found.iter().map(|group| group.map(|group| (group.start(), group.end()))).collect()),
        }
    }

    /// Every capture group of the first match that starts at byte `start` or later; the text
    /// before `start` still counts for lookbehinds and word boundaries.
    pub fn captures_from(&self, text: &str, start: usize) -> Option<Vec<Option<(usize, usize)>>> {
        match self {
            Pattern::Plain(plain) => plain
                .captures_at(text, start)
                .map(|found| found.iter().map(|group| group.map(|group| (group.start(), group.end()))).collect()),
            Pattern::Fancy(fancy) => fancy
                .captures_from_pos(text, start)
                .ok()
                .flatten()
                .map(|found| found.iter().map(|group| group.map(|group| (group.start(), group.end()))).collect()),
        }
    }

    /// Every non-overlapping match, as byte ranges.
    pub fn find_all(&self, text: &str) -> Vec<(usize, usize)> {
        match self {
            Pattern::Plain(plain) => plain.find_iter(text).map(|found| (found.start(), found.end())).collect(),
            Pattern::Fancy(fancy) => {
                fancy.find_iter(text).filter_map(Result::ok).map(|found| (found.start(), found.end())).collect()
            }
        }
    }

    /// `text` with every match replaced by `with` (`$1` names a group).
    pub fn replace_all<'a>(&self, text: &'a str, with: &str) -> Cow<'a, str> {
        match self {
            Pattern::Plain(plain) => plain.replace_all(text, with),
            Pattern::Fancy(fancy) => fancy.replace_all(text, with),
        }
    }

    /// `text` with the first `limit` matches replaced (all when `limit` is 0).
    pub fn replacen<'a>(&self, text: &'a str, limit: usize, with: &str) -> Cow<'a, str> {
        match self {
            Pattern::Plain(plain) => plain.replacen(text, limit, with),
            Pattern::Fancy(fancy) => fancy.replacen(text, limit, with),
        }
    }

    /// The groups of every non-overlapping match (group 0 first; None for a group that took no
    /// part), as byte ranges.
    pub fn captures_all(&self, text: &str) -> Vec<Vec<Option<(usize, usize)>>> {
        match self {
            Pattern::Plain(plain) => plain
                .captures_iter(text)
                .map(|found| found.iter().map(|group| group.map(|group| (group.start(), group.end()))).collect())
                .collect(),
            Pattern::Fancy(fancy) => fancy
                .captures_iter(text)
                .filter_map(Result::ok)
                .map(|found| found.iter().map(|group| group.map(|group| (group.start(), group.end()))).collect())
                .collect(),
        }
    }

    /// `text` with each match replaced by what `with` makes of its groups (byte ranges into `text`).
    pub fn replace_with(&self, text: &str, mut with: impl FnMut(&[Option<(usize, usize)>]) -> String) -> String {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for groups in self.captures_all(text) {
            let (start, end) = groups[0].expect("the whole match");
            out.push_str(&text[last..start]);
            out.push_str(&with(&groups));
            last = end;
        }
        out.push_str(&text[last..]);
        out
    }

    /// `text` split around the matches.
    pub fn split<'a>(&self, text: &'a str) -> Vec<&'a str> {
        let mut parts = Vec::new();
        let mut last = 0;
        for (start, end) in self.find_all(text) {
            parts.push(&text[last..start]);
            last = end;
        }
        parts.push(&text[last..]);
        parts
    }
}

#[cfg(test)]
mod tests;
