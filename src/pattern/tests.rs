use super::*;

#[test]
fn word_characters_are_letters_numbers_and_the_underscore() {
    let trailing = Pattern::compiled(r"[^\w]+$");
    assert_eq!(trailing.replace_all("Marvelfan\u{fe0f}\u{200d}\u{fe0f}", ""), "Marvelfan");
    assert_eq!(trailing.replace_all("Evangeline \u{2da}\u{22c6}\u{e3a}", ""), "Evangeline");
    let letters = Pattern::compiled(r"^[^\W\d_]+$");
    assert!(letters.is_match("Émile") && letters.is_match("½") && !letters.is_match("a1") && !letters.is_match("a_b"));
    assert!(Pattern::compiled(r"\w").is_match("²"));
    assert!(!Pattern::compiled(r"\w").is_match("\u{301}"));
}

#[test]
fn spaces_include_the_information_separators() {
    assert!(Pattern::compiled(r"^\s$").is_match("\u{1f}"));
    assert!(!Pattern::compiled(r"^\S$").is_match("\u{1c}"));
    assert!(Pattern::compiled(r"^[\s]+$").is_match(" \u{a0}\u{1e}"));
}

#[test]
fn brackets_hold_characters_only() {
    assert!(Pattern::compiled(r"^[[]$").is_match("["));
    assert!(Pattern::compiled(r"^[a&&b]+$").is_match("a&b"));
    assert!(Pattern::compiled(r"^[~~x]+$").is_match("~x"));
    assert!(Pattern::compiled(r"^[]a]+$").is_match("]a"));
    assert!(Pattern::compiled(r"(?<=[^\W\d_]) y (?=[A-Z])").is_match("García y José"));
}

#[test]
fn word_boundaries_follow_the_word_characters() {
    let word = Pattern::compiled(r"\bby\b");
    assert!(word.is_match("by Jane") && word.is_match("(by)") && !word.is_match("bypass"));
    // A combining mark is no word character: a boundary lies before it.
    assert!(Pattern::compiled(r"e\b").is_match("e\u{301}"));
    assert!(Pattern::compiled(r"\Bx\B").is_match("axb") && !Pattern::compiled(r"\Bx").is_match("x"));
}

#[test]
fn a_lookaround_is_searched_along_a_whole_long_text() {
    let pattern = Pattern::compiled("(?<![a-z0-9])(?:already a subscriber|sign in to read)(?![a-z0-9])");
    let text = format!("{}already a subscriber? log in", "<div class=\"x\">some page text</div>".repeat(60_000));
    assert!(pattern.is_match(&text));
    assert_eq!(pattern.find_all(&text).len(), 1);
    assert_eq!(pattern.replace_all(&text, "").len(), text.len() - "already a subscriber".len());
}
