use super::*;

#[test]
fn html_references_decode_as_in_html() {
    assert_eq!(unescape_html("&amp;lt; &eacute; &#8217; &#x27; &notit; &copy2026 &#150;"), "&lt; é ’ ' ¬it; ©2026 –");
}

#[test]
fn the_output_tree_becomes_text() {
    let mut dom = Dom::new();
    let body = dom.element("body");
    let head = dom.sub_element(body, "head");
    dom.set_text(head, Some("Title".to_owned()));
    let paragraph = dom.sub_element(body, "p");
    dom.set_text(paragraph, Some("One".to_owned()));
    let line_break = dom.sub_element(paragraph, "lb");
    dom.set_tail(line_break, Some("two".to_owned()));
    let list = dom.sub_element(body, "list");
    for item in ["a", "b"] {
        let element = dom.sub_element(list, "item");
        dom.set_text(element, Some(item.to_owned()));
    }
    assert_eq!(xml_to_text(&mut dom, Some(body)), "Title\nOne\ntwo\n- a\n- b");
    assert_eq!(xml_to_text(&mut dom, None), "");
}
