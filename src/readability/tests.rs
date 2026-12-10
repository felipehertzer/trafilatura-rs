use super::*;
use crate::htmlprocessing::tests::{P1, P2, P3, story_page};
use crate::parse::load_html;

#[test]
fn readability_keeps_the_scored_article() {
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, &story_page()).unwrap();
    let article = summary(&mut dom, tree);
    assert_eq!(dom.tag(article), "div");
    assert_eq!(dom.text_content(article), format!("Story{P1}line two{P2}A quote{P3}"));
}
