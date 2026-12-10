//! A compiled regular expression: the `regex` crate, or `fancy-regex` for the patterns that need
//! a lookaround or a backreference.

use std::borrow::Cow;

#[derive(Debug)]
pub enum Pattern {
    Plain(regex::Regex),
    Fancy(fancy_regex::Regex),
}

impl Pattern {
    /// Compile `source`; `ignore_case` as the `i` flag.
    pub fn new(source: &str, ignore_case: bool) -> Result<Pattern, String> {
        let flagged = if ignore_case { format!("(?i){source}") } else { source.to_owned() };
        match regex::Regex::new(&flagged) {
            Ok(plain) => Ok(Pattern::Plain(plain)),
            Err(_) => {
                fancy_regex::Regex::new(&flagged).map(Pattern::Fancy).map_err(|error| format!("{source}: {error}"))
            }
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
