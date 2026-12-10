use super::*;

#[test]
fn lines_lose_their_spacing_entities_and_extra_spaces() {
    assert_eq!(line_processing("  a\u{a0} b\tc  ", false, false).as_deref(), Some("a b c"));
    assert_eq!(line_processing("  a\u{a0} b\tc  ", false, true).as_deref(), Some(" a b c "));
    assert_eq!(line_processing("&nbsp;x&#13;y", false, false).as_deref(), Some("x y"));
    assert_eq!(line_processing("\u{200c}\u{200d}", false, false), None);
    assert_eq!(line_processing("   ", false, false), None);
    assert_eq!(
        sanitize("  first line \n\n  second\u{a0}line  \n   \n", false, false).as_deref(),
        Some("first line\nsecond line")
    );
    assert_eq!(trim(" a \n b\u{a0}"), "a b");
}

#[test]
fn texts_and_files_are_told_apart() {
    assert_eq!(
        [None, Some(""), Some("   "), Some("a"), Some(" \n x")].map(text_chars_test),
        [false, false, false, true, true]
    );
    assert_eq!(
        [Some("a.jpg"), Some("a.JPEG?x=1"), Some("a.html"), None, Some("b.webp#f")].map(is_image_file),
        [true, true, false, false, true]
    );
}

#[test]
fn case_folds_fully() {
    assert_eq!(casefold("Straße"), casefold("STRASSE"));
    assert_eq!(char_len("café"), 4);
}
