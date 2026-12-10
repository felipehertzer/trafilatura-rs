//! A text's fingerprint: a hash of the bag of its longer words, the same for texts that differ
//! only in spacing, punctuation and markup.

use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE;
use blake2::Blake2b;
use blake2::digest::Digest;
use blake2::digest::consts::U12;
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::pattern::Pattern;

static MARKUP: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("<[^<]+?>"));

/// Scripts written without spaces between words (Chinese, Japanese, Thai, Lao, Myanmar, Khmer):
/// a token there is a run of clauses joined by the script's punctuation, not one word.
static UNSPACED_SCRIPT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        "[\u{0e00}-\u{0eff}\u{1000}-\u{109f}\u{1780}-\u{17ff}\u{3040}-\u{30ff}\u{3400}-\u{4dbf}\u{4e00}-\u{9fff}\u{f900}-\u{faff}]",
    )
});

/// How many words the sample aims at.
const SAMPLE_LENGTH: usize = 64;

/// A letter or a number (the general categories L and N).
fn is_alphanumeric(ch: char) -> bool {
    use GeneralCategory::*;
    matches!(
        get_general_category(ch),
        UppercaseLetter
            | LowercaseLetter
            | TitlecaseLetter
            | ModifierLetter
            | OtherLetter
            | DecimalNumber
            | LetterNumber
            | OtherNumber
    )
}

fn is_mark(ch: char) -> bool {
    matches!(
        get_general_category(ch),
        GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark | GeneralCategory::EnclosingMark
    )
}

fn is_punctuation(ch: char) -> bool {
    use GeneralCategory::*;
    matches!(
        get_general_category(ch),
        ConnectorPunctuation
            | DashPunctuation
            | OpenPunctuation
            | ClosePunctuation
            | InitialPunctuation
            | FinalPunctuation
            | OtherPunctuation
    )
}

/// A word: letters and numbers only.
fn is_word(token: &str) -> bool {
    !token.is_empty() && token.chars().all(is_alphanumeric)
}

/// A word with combining marks (Thai, Tamil and Hindi vowel signs, decomposed accents).
fn is_word_with_marks(token: &str) -> bool {
    token.chars().all(|ch| is_alphanumeric(ch) || is_mark(ch)) && token.chars().any(is_alphanumeric)
}

fn is_sampled_word(token: &str) -> bool {
    is_word(token) || (!token.is_ascii() && is_word_with_marks(token))
}

/// The text's words: its tokens without the ASCII punctuation around them, the clauses of a
/// script without spaces split at its punctuation.
fn words(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for token in text.split_whitespace() {
        let token = token.trim_matches(|ch: char| ch.is_ascii_punctuation());
        if is_sampled_word(token) {
            found.push(token.to_owned());
        } else if UNSPACED_SCRIPT.is_match(token) {
            let spaced: String = token.chars().map(|ch| if is_punctuation(ch) { ' ' } else { ch }).collect();
            found.extend(
                spaced.split_whitespace().filter(|part| is_word(part) || is_word_with_marks(part)).map(str::to_owned),
            );
        }
    }
    if found.is_empty() {
        let spaced: String = text.chars().map(|ch| if is_punctuation(ch) { ' ' } else { ch }).collect();
        found = spaced.split_whitespace().filter(|part| is_sampled_word(part)).map(str::to_owned).collect();
    }
    found
}

/// The longest words of the text, as long as there are enough of them (half the sample).
fn sample_tokens(text: &str) -> Vec<String> {
    let tokens = words(text);
    for shortest in (1..=4).rev() {
        let sample: Vec<&String> = tokens.iter().filter(|token| token.chars().count() > shortest).collect();
        if sample.len() * 2 >= SAMPLE_LENGTH {
            return sample.into_iter().cloned().collect();
        }
    }
    tokens
}

/// A file-name-safe fingerprint of a text, its markup left out: a 12-byte BLAKE2b hash of its
/// word sample in 16 characters of URL-safe base64.
pub fn hash_filename(content: &str) -> String {
    let sample = sample_tokens(&MARKUP.replace_all(content, "")).join(" ");
    URL_SAFE.encode(Blake2b::<U12>::digest(sample.as_bytes()))
}

#[cfg(test)]
mod tests;
