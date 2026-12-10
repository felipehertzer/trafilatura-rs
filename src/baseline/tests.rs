use super::*;
use crate::parse::load_html;

#[test]
fn the_baseline_takes_the_article_paragraphs() {
    let mut dom = Dom::new();
    let page = "<html><body><nav>Menu</nav><article><p>First paragraph of the article.</p><p>Second one.</p></article><script>var x;</script></body></html>";
    let tree = load_html(&mut dom, page).unwrap();
    let (_, text, length) = baseline(&mut dom, tree);
    assert_eq!((text.as_str(), length), ("First paragraph of the article.\nSecond one.", 43));
    assert_eq!(html2txt(&mut dom, tree, true), "Menu First paragraph of the article. Second one.");
}

#[test]
fn the_baseline_reads_an_article_body_from_json_ld() {
    let mut dom = Dom::new();
    let page = r#"<html><head><script type="application/ld+json">{"@type":"NewsArticle","articleBody":"The whole body of the article from JSON-LD, long enough to count as text for the baseline extraction to accept it."}</script></head><body><p>x</p></body></html>"#;
    let tree = load_html(&mut dom, page).unwrap();
    let (_, text, length) = baseline(&mut dom, tree);
    assert_eq!(length, 114);
    assert!(text.starts_with("The whole body of the article from JSON-LD"), "{text}");
}
