//! A language's words for dates and their translation into the English tokens the parser reads
//! (dateparser's `Locale` and `Dictionary`, normalized: accents and other combining marks left out).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use fancy_regex::Regex as FancyRegex;
use regex::Regex;
use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::category::{GeneralCategory, decimal_value, get_general_category, is_decimal, is_digit};
use crate::utils::py_isspace;

/// The tokens the parser reads whatever the language.
pub(super) const PARSER_KNOWN_TOKENS: [&str; 6] = ["am", "pm", "UTC", "GMT", "Z", "early_morning"];
pub(super) const ALWAYS_KEEP_TOKENS: [&str; 6] = ["+", ":", ".", " ", "-", "/"];
pub(super) const KNOWN_WORD_TOKENS: [&str; 38] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
    "century",
    "decade",
    "fortnight",
    "year",
    "month",
    "week",
    "day",
    "hour",
    "minute",
    "second",
    "ago",
    "in",
    "am",
    "pm",
    "early_morning",
    "morning",
    "afternoon",
    "evening",
    "night",
];
/// The tokens always skipped (the settings' SKIP_TOKENS).
const SKIP_TOKENS: [&str; 1] = ["t"];
/// The most readings of a date string with words of several meanings.
pub(super) const MAX_TRANSLATIONS: usize = 16;
/// The characters stripped from a word's ends.
const PUNCTUATION: &[char] = &['(', ')', '"', '\'', '{', '}', '[', ']', ',', '.', '،'];
/// The Arabic letters Persian writes otherwise.
pub(super) const VARIANT_LETTERS: [char; 4] = ['ی', 'ک', 'ي', 'ك'];

/// The text in NFKD form without its nonspacing marks.
pub(super) fn normalize_unicode(text: &str) -> String {
    text.nfkd().filter(|ch| get_general_category(*ch) != GeneralCategory::NonspacingMark).collect()
}

/// Whether the text is digits (Python's `str.isdigit`).
pub(super) fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.chars().all(is_digit)
}

fn strings(info: &Map<String, Value>, key: &str) -> Vec<String> {
    info.get(key)
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}

fn flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => matches!(text.trim().to_lowercase().as_str(), "true" | "1" | "yes"),
        _ => false,
    }
}

/// A pattern of Python's `regex` module made one for fancy-regex: `\Z` is `\z`, `$` an end
/// that may follow a last newline.
pub(super) fn fancy(pattern: &str) -> Option<FancyRegex> {
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut chars = pattern.chars().peekable();
    let mut in_class = false;
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let next = chars.next();
                match next {
                    Some('Z') if !in_class => out.push_str(r"\z"),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            }
            '[' if !in_class => {
                in_class = true;
                out.push(ch);
                // a closing bracket first in the class is a member
                if chars.peek() == Some(&'^') {
                    out.push(chars.next().unwrap_or('^'));
                }
                if chars.peek() == Some(&']') {
                    out.push_str(r"\]");
                    chars.next();
                }
            }
            ']' if in_class => {
                in_class = false;
                out.push(ch);
            }
            '$' if !in_class => out.push_str(r"(?=\n?\z)"),
            other => out.push(other),
        }
    }
    FancyRegex::new(&out).ok()
}

/// A replacement template of Python's `re` (`\1`, `\g<1>`, `\g<name>`, `\\`, `\n`...) filled in
/// with a match's groups; a group that took no part gives nothing.
pub(super) fn expand(template: &str, captures: &fancy_regex::Captures<'_, str>) -> String {
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some(digit) if digit.is_ascii_digit() => {
                let mut number = digit.to_string();
                if let Some(next) = chars.peek().filter(|next| next.is_ascii_digit()) {
                    number.push(*next);
                    chars.next();
                }
                let index: usize = number.parse().unwrap_or(0);
                out.push_str(captures.get(index).map_or("", |group| group.as_str()));
            }
            Some('g') if chars.peek() == Some(&'<') => {
                chars.next();
                let name: String = chars.by_ref().take_while(|ch| *ch != '>').collect();
                let group = match name.parse::<usize>() {
                    Ok(index) => captures.get(index),
                    Err(_) => captures.name(&name),
                };
                out.push_str(group.map_or("", |group| group.as_str()));
            }
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Every match of `pattern` replaced with the template, the text between kept (Python's
/// `pattern.sub`: after an empty match, the next one may not be empty at the same place).
pub(super) fn sub(pattern: &FancyRegex, template: &str, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut position = 0;
    let mut must_advance = false;
    while position <= text.len() {
        let Ok(Some(mut captures)) = pattern.captures_from_pos(text, position) else { break };
        let mut whole = captures.get(0).expect("the whole match");
        if must_advance && whole.start() == position && whole.end() == position {
            let Some(ch) = text[position..].chars().next() else { break };
            match pattern.captures_from_pos(text, position + ch.len_utf8()) {
                Ok(Some(next)) => {
                    captures = next;
                    whole = captures.get(0).expect("the whole match");
                }
                _ => break,
            }
        }
        out.push_str(&text[last..whole.start()]);
        out.push_str(&expand(template, &captures));
        last = whole.end();
        must_advance = whole.start() == whole.end();
        position = whole.end();
    }
    out.push_str(&text[last..]);
    out
}

/// Non-ASCII decimal digits written as ASCII ones.
pub(super) fn translate_numerals(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if !ch.is_ascii() && is_decimal(ch) {
                char::from_digit(decimal_value(ch).unwrap_or(0), 10).unwrap_or(ch)
            } else {
                ch
            }
        })
        .collect()
}

static WORD_CHAR: OnceLock<Regex> = OnceLock::new();

/// Whether the token holds a word character other than `_` (dateparser keeps those).
fn has_word_char(token: &str) -> bool {
    WORD_CHAR.get_or_init(|| Regex::new(r"[^\W_]").expect("a valid pattern")).is_match(token)
}

/// The words of a language and what they mean, keys normalized.
pub(super) struct Dictionary {
    order: Vec<String>,
    values: HashMap<String, Option<String>>,
    meanings: HashMap<String, Vec<String>>,
    month_translations: HashSet<String>,
    weekday_month_conflicts: HashMap<String, String>,
    relative_strings: Vec<String>,
    no_word_spacing: bool,
    split_words: OnceLock<Regex>,
    split_relative: OnceLock<Option<FancyRegex>>,
    match_relative: OnceLock<Option<FancyRegex>>,
}

impl Dictionary {
    fn new(info: &Map<String, Value>) -> Dictionary {
        let mut order: Vec<String> = Vec::new();
        let mut values: HashMap<String, Option<String>> = HashMap::new();
        let mut put = |order: &mut Vec<String>, key: String, value: Option<String>| {
            if !values.contains_key(&key) {
                order.push(key.clone());
            }
            values.insert(key, value);
        };
        for key in ["skip", "pertain"] {
            for word in strings(info, key) {
                put(&mut order, word.to_lowercase(), None);
            }
        }
        // the meanings of each translation, translations in the order first seen
        let mut meanings: Vec<(String, Vec<String>)> = Vec::new();
        for word in KNOWN_WORD_TOKENS {
            for translation in strings(info, word).iter().map(|text| text.to_lowercase()) {
                put(&mut order, translation.clone(), Some(word.to_owned()));
                match meanings.iter_mut().find(|(known, _)| *known == translation) {
                    Some((_, list)) => list.push(word.to_owned()),
                    None => meanings.push((translation, vec![word.to_owned()])),
                }
            }
        }
        let mut weekday_translations: Vec<(String, String)> = Vec::new();
        for word in &KNOWN_WORD_TOKENS[..7] {
            for token in strings(info, word).iter().map(|text| text.to_lowercase()) {
                match weekday_translations.iter_mut().find(|(known, _)| *known == token) {
                    Some((_, value)) => *value = (*word).to_owned(),
                    None => weekday_translations.push((token, (*word).to_owned())),
                }
            }
        }
        let month_translations: HashSet<String> = KNOWN_WORD_TOKENS[7..19]
            .iter()
            .flat_map(|word| strings(info, word))
            .map(|text| text.to_lowercase())
            .collect();
        let weekday_month_conflicts =
            weekday_translations.into_iter().filter(|(token, _)| month_translations.contains(token)).collect();
        for token in ALWAYS_KEEP_TOKENS {
            put(&mut order, token.to_owned(), Some(token.to_owned()));
        }
        for token in PARSER_KNOWN_TOKENS {
            put(&mut order, token.to_lowercase(), Some(token.to_owned()));
        }
        if let Some(Value::Object(relative)) = info.get("relative-type") {
            for (key, translations) in relative {
                for translation in translations.as_array().into_iter().flatten().filter_map(Value::as_str) {
                    put(&mut order, translation.to_lowercase(), Some(key.clone()));
                }
            }
        }
        let relative_strings: Vec<String> = match info.get("relative-type-regex") {
            Some(Value::Object(relative)) => relative
                .values()
                .flat_map(|list| list.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        };
        // normalized: a key that only differs by its marks from another key gives way to it,
        // unless it is a word to skip
        let skipped: Vec<String> = strings(info, "skip").into_iter().chain(strings(info, "pertain")).collect();
        let mut normalized_order: Vec<String> = Vec::new();
        let mut normalized: HashMap<String, Option<String>> = HashMap::new();
        let mut conflicting: Vec<String> = Vec::new();
        for key in &order {
            let folded = normalize_unicode(key);
            if *key != folded && values.contains_key(&folded) {
                conflicting.push(key.clone());
            } else {
                if !normalized.contains_key(&folded) {
                    normalized_order.push(folded.clone());
                }
                normalized.insert(folded, values[key].clone());
            }
        }
        for key in conflicting {
            if skipped.contains(&key) {
                let folded = normalize_unicode(&key);
                if !normalized.contains_key(&folded) {
                    normalized_order.push(folded.clone());
                }
                normalized.insert(folded, values[&key].clone());
            }
        }
        let mut normalized_meanings: HashMap<String, Vec<String>> = HashMap::new();
        for (key, list) in &meanings {
            let entry = normalized_meanings.entry(normalize_unicode(key)).or_default();
            for meaning in list {
                if !entry.contains(meaning) {
                    entry.push(meaning.clone());
                }
            }
        }
        Dictionary {
            order: normalized_order,
            values: normalized,
            meanings: normalized_meanings,
            month_translations,
            weekday_month_conflicts,
            relative_strings: relative_strings.iter().map(|text| normalize_unicode(text)).collect(),
            no_word_spacing: flag(info.get("no_word_spacing")),
            split_words: OnceLock::new(),
            split_relative: OnceLock::new(),
            match_relative: OnceLock::new(),
        }
    }

    pub(super) fn contains(&self, key: &str) -> bool {
        SKIP_TOKENS.contains(&key) || self.values.contains_key(key)
    }

    /// What a word means: None for a word to skip.
    pub(super) fn get(&self, key: &str) -> Option<Option<&str>> {
        if SKIP_TOKENS.contains(&key) {
            return Some(None);
        }
        self.values.get(key).map(Option::as_deref)
    }

    fn words(&self) -> impl Iterator<Item = &str> {
        SKIP_TOKENS.iter().copied().chain(self.order.iter().map(String::as_str))
    }

    pub(super) fn is_unambiguous_month(&self, token: &str) -> bool {
        self.month_translations.contains(token) && !self.weekday_month_conflicts.contains_key(token)
    }

    pub(super) fn weekday_month_conflict(&self, token: &str) -> Option<&str> {
        self.weekday_month_conflicts.get(token).map(String::as_str)
    }

    /// A word's meaning first, then its others.
    pub(super) fn meanings(&self, key: &str) -> Vec<String> {
        let Some(Some(default)) = self.get(key) else { return Vec::new() };
        let mut found = vec![default.to_owned()];
        found.extend(self.meanings.get(key).into_iter().flatten().filter(|meaning| *meaning != default).cloned());
        found
    }

    /// The relative strings without parentheses, longest first.
    fn sorted_relative_strings(&self) -> Vec<String> {
        let mut sorted: Vec<String> = self.relative_strings.iter().map(|text| text.replace(['(', ')'], "")).collect();
        sorted.sort_by_key(|text| std::cmp::Reverse(text.chars().count()));
        sorted
    }

    fn match_relative(&self) -> Option<&FancyRegex> {
        self.match_relative
            .get_or_init(|| {
                let sorted = self.sorted_relative_strings();
                (!sorted.is_empty()).then(|| fancy(&format!("(?i)^({})$", sorted.join("|")))).flatten()
            })
            .as_ref()
    }

    fn split_relative(&self) -> Option<&FancyRegex> {
        self.split_relative
            .get_or_init(|| {
                // with no relative strings the group is empty: the pattern still matches between
                // two characters that are no letters, and splits there
                let group = self.sorted_relative_strings().join("|");
                let pattern = if self.no_word_spacing {
                    format!(r"(?i)(?!(?<=\d)\d)({group})")
                } else {
                    format!(r"(?i)(?:\A|(?<=[\W_]))({group})(?=\z|[\W_])")
                };
                fancy(&pattern)
            })
            .as_ref()
    }

    fn matches_relative(&self, token: &str) -> bool {
        match self.match_relative() {
            Some(pattern) => pattern.is_match(token).unwrap_or(false),
            // nothing but the empty string matches an empty alternation
            None => token.is_empty(),
        }
    }

    fn is_known_token(&self, token: &str) -> bool {
        is_digits(token) || self.matches_relative(token) || self.contains(token)
    }

    /// Whether every token is known, and not all are separators.
    pub(super) fn are_tokens_valid(&self, tokens: &[String]) -> bool {
        if tokens.iter().all(|token| ALWAYS_KEEP_TOKENS.contains(&token.as_str())) {
            return false;
        }
        tokens.iter().all(|token| self.is_known_token(token))
    }

    /// The text in tokens: relative expressions, known words and the rest, numbers apart.
    pub(super) fn split(&self, text: &str, keep_formatting: bool) -> Vec<String> {
        if text.is_empty() {
            return Vec::new();
        }
        // Python's split: at every match, empty ones too (not twice at one place)
        let mut pieces: Vec<String> = Vec::new();
        match self.split_relative() {
            Some(pattern) => {
                let mut last = 0;
                let mut position = 0;
                let mut must_advance = false;
                while position <= text.len() {
                    let Ok(Some(mut captures)) = pattern.captures_from_pos(text, position) else { break };
                    let mut whole = captures.get(0).expect("the whole match");
                    if must_advance && whole.start() == position && whole.end() == position {
                        let Some(ch) = text[position..].chars().next() else { break };
                        match pattern.captures_from_pos(text, position + ch.len_utf8()) {
                            Ok(Some(next)) => {
                                captures = next;
                                whole = captures.get(0).expect("the whole match");
                            }
                            _ => break,
                        }
                    }
                    pieces.push(text[last..whole.start()].to_owned());
                    pieces.push(captures.get(1).map_or("", |group| group.as_str()).to_owned());
                    last = whole.end();
                    must_advance = whole.start() == whole.end();
                    position = whole.end();
                }
                pieces.push(text[last..].to_owned());
            }
            None => pieces.push(text.to_owned()),
        }
        let mut tokens = Vec::new();
        for piece in pieces {
            if self.matches_relative(&piece) {
                tokens.push(piece);
            } else {
                tokens.extend(self.split_by_known_words(&piece, keep_formatting));
            }
        }
        tokens.retain(|token| !token.is_empty());
        tokens
    }

    fn should_capture(token: &str, keep_formatting: bool) -> bool {
        keep_formatting || ALWAYS_KEEP_TOKENS.contains(&token) || has_word_char(token)
    }

    fn split_by_numerals(text: &str, keep_formatting: bool) -> Vec<String> {
        let mut parts = Vec::new();
        let mut current = String::new();
        let mut in_digits = false;
        for ch in text.chars() {
            let digit = is_decimal(ch);
            if digit != in_digits && !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
            in_digits = digit;
            current.push(ch);
        }
        // the split's empty pieces around the digits are left out anyway
        parts.push(current);
        parts.into_iter().filter(|part| Dictionary::should_capture(part, keep_formatting)).collect()
    }

    /// The known words, longest first, as one alternation followed by a word's end.
    fn split_words(&self) -> &Regex {
        self.split_words.get_or_init(|| {
            let mut words: Vec<&str> = self.words().collect();
            words.sort_by_key(|word| std::cmp::Reverse(word.chars().count()));
            let group = words.iter().map(|word| regex::escape(word)).collect::<Vec<_>>().join("|");
            let pattern =
                if self.no_word_spacing { format!("(?i)({group})") } else { format!(r"(?i)({group})(?:\z|[\W_\d])") };
            Regex::new(&pattern).expect("a valid word pattern")
        })
    }

    /// The next known word from `position`: at the position itself, or after a character that
    /// is no letter (as dateparser's `\G|\W|_|\d` before the word).
    fn next_known_word(&self, text: &str, position: usize) -> Option<(usize, usize)> {
        let words = self.split_words();
        let mut from = position;
        while from <= text.len() {
            let captures = words.captures_at(text, from)?;
            let word = captures.get(1).expect("the word");
            let start = word.start();
            let bounded = self.no_word_spacing
                || start == position
                || text[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|before| !has_word_char(&before.to_string()) || is_decimal(before));
            if bounded {
                return Some((start, word.end()));
            }
            from = start + text[start..].chars().next().map_or(1, char::len_utf8);
        }
        None
    }

    fn split_by_known_words(&self, text: &str, keep_formatting: bool) -> Vec<String> {
        let mut split: Vec<String> = Vec::new();
        let mut position = 0;
        while position < text.len() {
            let current: Vec<String> = match self.next_known_word(text, position) {
                None => {
                    let rest = &text[position..];
                    position = text.len();
                    if Dictionary::should_capture(rest, keep_formatting) {
                        Dictionary::split_by_numerals(rest, keep_formatting)
                    } else {
                        Vec::new()
                    }
                }
                Some((start, end)) => {
                    let (unparsed, known) = (&text[position..start], &text[start..end]);
                    let mut current: Vec<String> = if Dictionary::should_capture(known, keep_formatting) {
                        vec![known.to_owned()]
                    } else {
                        Vec::new()
                    };
                    if !unparsed.is_empty() && Dictionary::should_capture(unparsed, keep_formatting) {
                        let mut numbers = Dictionary::split_by_numerals(unparsed, keep_formatting);
                        numbers.append(&mut current);
                        current = numbers;
                    }
                    position = if end > position { end } else { text.len() };
                    current
                }
            };
            for token in current {
                if split.last().is_some_and(|last| is_digits(last))
                    && matches!(token.as_str(), "st" | "nd" | "rd" | "th")
                {
                    continue;
                }
                split.push(token);
            }
        }
        split
    }
}

/// A language (or one of its regions) as dateparser reads dates in it.
pub(super) struct Locale {
    pub(super) date_order: Option<String>,
    name: String,
    translates_letters: bool,
    dictionary: Dictionary,
    simplifications: Vec<(Option<FancyRegex>, String)>,
    relative_translations: Vec<(Vec<FancyRegex>, String)>,
    /// The letters Persian writes otherwise, for a locale that reads both.
    pub(super) native: Option<Box<Locale>>,
}

impl Locale {
    pub(super) fn new(shortname: &str, info: &Map<String, Value>, native: Option<&Map<String, Value>>) -> Locale {
        let name = info.get("name").and_then(Value::as_str).unwrap_or(shortname).to_owned();
        let no_word_spacing = flag(info.get("no_word_spacing"));
        let simplifications = info
            .get("simplifications")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .filter_map(|simplification| simplification.iter().next())
            .map(|(pattern, replacement)| {
                let pattern = normalize_unicode(pattern);
                let replacement = match replacement {
                    Value::String(text) => normalize_unicode(text),
                    other => other.to_string(),
                };
                let compiled = if no_word_spacing {
                    format!(r"(?i)(?!(?<=\d)\d){pattern}")
                } else {
                    format!(r"(?i)(?:\A|(?<=[\W_])){pattern}(?=\z|[\W_])")
                };
                (fancy(&compiled), replacement)
            })
            .collect();
        let relative_translations = match info.get("relative-type-regex") {
            Some(Value::Object(relative)) => relative
                .iter()
                .map(|(key, values)| {
                    let mut translations: Vec<String> = values
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(normalize_unicode)
                        .collect();
                    translations.sort_by_key(|text| std::cmp::Reverse(text.chars().count()));
                    let patterns = translations
                        .iter()
                        .filter_map(|text| fancy(&format!("(?i)^(?:{})$", text.replace(r"(\d+", r"(?P<n>\d+"))))
                        .collect();
                    (patterns, key.clone())
                })
                .collect(),
            _ => Vec::new(),
        };
        let language = shortname.split('-').next().unwrap_or(shortname);
        Locale {
            date_order: info.get("date_order").and_then(Value::as_str).map(str::to_owned),
            name,
            translates_letters: native.is_some() && matches!(language, "ar" | "fa"),
            dictionary: Dictionary::new(info),
            simplifications,
            relative_translations,
            native: native.map(|native| Box::new(Locale::new(shortname, native, None))),
        }
    }

    /// The locale that decides whether this one applies: the one without letter variants.
    pub(super) fn applicability(&self) -> &Locale {
        self.native.as_deref().unwrap_or(self)
    }

    pub(super) fn translates_letters(&self) -> bool {
        self.translates_letters
    }

    fn simplify(&self, text: &str) -> String {
        let mut text = text.to_lowercase();
        if self.translates_letters {
            text = text.replace('ی', "ي").replace('ک', "ك");
        }
        for (pattern, replacement) in &self.simplifications {
            if let Some(pattern) = pattern {
                text = sub(pattern, replacement, &text).to_lowercase();
            }
        }
        if self.name == "ru" {
            text = russian_compound_ordinals(&text);
        }
        text
    }

    fn prepare(&self, text: &str) -> String {
        self.simplify(&normalize_unicode(&translate_numerals(text)))
    }

    /// Whether every word of the text is one of the language.
    pub(super) fn is_applicable(&self, text: &str) -> bool {
        let tokens = self.dictionary.split(&self.prepare(text), false);
        self.dictionary.are_tokens_valid(&tokens)
    }

    /// The text in the parser's English tokens; with `alternative`, the reading of that rank of
    /// the words with several meanings (None past the last one).
    pub(super) fn translate(&self, text: &str, alternative: usize) -> Option<String> {
        if alternative >= MAX_TRANSLATIONS {
            return None;
        }
        let dictionary = &self.dictionary;
        let mut tokens = dictionary.split(&self.prepare(text), false);
        let mut ambiguous: Vec<(usize, Vec<String>)> = Vec::new();
        let has_unambiguous_month = tokens.iter().any(|token| dictionary.is_unambiguous_month(&token.to_lowercase()));
        for (index, token) in tokens.iter_mut().enumerate() {
            let word = token.to_lowercase();
            if let Some((pattern, key)) = self.relative_translations.iter().find_map(|(patterns, key)| {
                patterns.iter().find(|pattern| pattern.is_match(&word).unwrap_or(false)).map(|pattern| (pattern, key))
            }) {
                *token = sub(pattern, key, &word);
                continue;
            }
            if has_unambiguous_month && let Some(weekday) = dictionary.weekday_month_conflict(&word) {
                *token = weekday.to_owned();
            } else if let Some(meaning) = dictionary.get(&word) {
                *token = meaning.unwrap_or("").to_owned();
                let meanings = dictionary.meanings(&word);
                if meanings.len() > 1 {
                    ambiguous.push((index, meanings));
                }
            }
        }
        if alternative > 0 {
            // the readings in the order of their product, the last word changing fastest
            let total: usize = ambiguous.iter().map(|(_, meanings)| meanings.len()).product();
            if alternative >= total {
                return None;
            }
            let mut rest = alternative;
            for (index, meanings) in ambiguous.iter().rev() {
                tokens[*index].clone_from(&meanings[rest % meanings.len()]);
                rest /= meanings.len();
            }
        }
        if tokens.iter().any(|token| token == "in") {
            clear_future_words(&mut tokens);
        }
        let mut filtered: Vec<String> = Vec::new();
        let mut trailing_spaces = 0;
        let mut index = 0;
        while index < tokens.len() {
            let token = &tokens[index];
            if token.is_empty() {
                let mut next_spaces = 0;
                let mut next = index + 1;
                while next < tokens.len() && tokens[next] == " " {
                    next_spaces += 1;
                    next += 1;
                }
                if trailing_spaces > 0 && next_spaces > 0 {
                    if next_spaces > trailing_spaces {
                        filtered.extend(std::iter::repeat_n(" ".to_owned(), next_spaces - trailing_spaces));
                        trailing_spaces = next_spaces;
                    }
                    index += next_spaces + 1;
                    continue;
                }
                index += 1;
                continue;
            }
            filtered.push(token.clone());
            trailing_spaces = if token == " " { trailing_spaces + 1 } else { 0 };
            index += 1;
        }
        Some(join(&filtered, " "))
    }
}

/// Russian ordinals written as two numbers ("20 1" for 21st) made one.
fn russian_compound_ordinals(text: &str) -> String {
    static PAIRS: OnceLock<FancyRegex> = OnceLock::new();
    let pattern = PAIRS.get_or_init(|| FancyRegex::new(r"\b(\d+)\s+(\d+)\b").expect("a valid pattern"));
    let mut out = String::new();
    let mut last = 0;
    let mut position = 0;
    while position < text.len() {
        let Ok(Some(captures)) = pattern.captures_from_pos(text, position) else { break };
        let whole = captures.get(0).expect("the whole match");
        let (first, second) = (&captures[1], &captures[2]);
        out.push_str(&text[last..whole.start()]);
        let combined = (matches!(first, "20" | "30") && second.chars().count() == 1 && second != "0")
            .then(|| Some(first.parse::<u32>().ok()? + second.parse::<u32>().ok()?))
            .flatten()
            .filter(|sum| *sum <= 31);
        match combined {
            Some(sum) => out.push_str(&sum.to_string()),
            None => out.push_str(whole.as_str()),
        }
        last = whole.end();
        position = whole.end().max(whole.start() + 1);
    }
    out.push_str(&text[last..]);
    out
}

/// "in" left out unless a unit of time follows ("in 3 days" stays, "in May" does not).
fn clear_future_words(words: &mut [String]) {
    const FRESHNESS: [&str; 10] =
        ["century", "decade", "fortnight", "day", "week", "month", "year", "hour", "minute", "second"];
    let bare: HashSet<&str> =
        words.iter().filter(|word| !word.is_empty()).map(|word| word.trim_matches(PUNCTUATION)).collect();
    if FRESHNESS.iter().all(|word| !bare.contains(word))
        && let Some(index) = words.iter().position(|word| word == "in")
    {
        words[index].clear();
    }
}

/// Tokens joined with the separator, none around the separators dateparser keeps.
pub(super) fn join(tokens: &[String], separator: &str) -> String {
    let Some(first) = tokens.first() else { return String::new() };
    let mut joined = first.clone();
    for pair in tokens.windows(2) {
        if !ALWAYS_KEEP_TOKENS.contains(&pair[0].as_str()) && !ALWAYS_KEEP_TOKENS.contains(&pair[1].as_str()) {
            joined.push_str(separator);
        }
        joined.push_str(&pair[1]);
    }
    joined
}

/// Whether a text holds a space as Python's `str.strip` sees it at its ends.
pub(super) fn strip(text: &str) -> &str {
    text.trim_matches(py_isspace)
}
