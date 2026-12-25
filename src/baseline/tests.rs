//! The cases of the fork's tests/baseline_tests.py on private helpers.

use super::*;

fn paragraphs(dom: &Dom, body: Node) -> Vec<String> {
    dom.children(body).iter().map(|p| dom.text_or_empty(*p).to_owned()).collect()
}

#[test]
fn test_baseline_dedup_keeps_cross_boundary_paragraph() {
    let p1 = "The meeting concluded with remarks about the annual budget";
    let p2 = "planning process that begins next week according to officials.";
    let p3 = "annual budget planning process that begins next week";
    let mut dom = Dom::new();
    let (body, ..) = build_body(&mut dom, [p1, p2, p3].map(str::to_owned), true, DEDUPE_SCAN_CAP);
    assert_eq!(dom.len(body), 3);
    assert_eq!(paragraphs(&dom, body)[2], p3);
}

#[test]
fn test_build_body_dedupe_cap() {
    let filler = "Opening paragraph content long enough to push the accumulated text past a tiny cap.";
    let dup = "This exact paragraph repeats and is well above the duplicate length gate for sure.";
    let mut dom = Dom::new();
    let (_, text, length) = build_body(&mut dom, [filler, dup, dup].map(str::to_owned), true, 50);
    assert_eq!(length, char_len(&text));
    assert_eq!(text.matches(dup).count(), 2);
    let (_, text, length) = build_body(&mut dom, [filler, dup, dup].map(str::to_owned), true, 200_000);
    assert_eq!(length, char_len(&text));
    assert_eq!(text.matches(dup).count(), 1);
}

#[test]
fn test_html_markup_detection() {
    for (text, expected) in [
        ("<p>", true),
        ("</div>", true),
        ("<br/>", true),
        ("<BR>", true),
        ("<p class='x'>", true),
        ("<img src=x/>", true),
        ("<p\nid=x>", true),
        ("a<p>b", true),
        ("<p class>", false),
        ("<pa>", false),
        ("<custom>", false),
        ("a < b and c > d", false),
        ("x = <b", false),
    ] {
        assert_eq!(HTML_MARKUP.is_match(text), expected, "{text}");
    }
}
