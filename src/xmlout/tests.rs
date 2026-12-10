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
    assert_eq!(xml_to_text(&mut dom, Some(body), false), "Title\nOne\ntwo\n- a\n- b");
    assert_eq!(xml_to_text(&mut dom, None, false), "");
}

/// The fork's `xml_tei_tests.py`, `test_sanity`: the private TEI helpers on bare elements.
#[test]
fn tei_helpers_leave_bare_elements_sound() {
    let mut dom = Dom::new();
    let element = dom.element("p");
    dom.set_text(element, Some("test".to_owned()));
    let backup = dom.deep_copy(element);
    handle_unwanted_tails(&mut dom, element);
    assert_eq!(dom.text(element), dom.text(backup));
    dom.set_tail(element, Some("tail".to_owned()));
    let backup = dom.deep_copy(element);
    handle_unwanted_tails(&mut dom, element);
    assert_eq!(dom.text(element), Some("test tail"));
    let div = dom.element("div");
    dom.append(div, backup);
    handle_unwanted_tails(&mut dom, backup);
    assert_eq!(dom.to_xml(div), "<div><p>test tail</p></div>");

    let new_elem = dom.element("div");
    wrap_unwanted_siblings_of_div(&mut dom, new_elem);
    let paragraph = dom.sub_element(new_elem, "p");
    move_element_one_level_up(&mut dom, paragraph);
    assert_eq!(dom.to_xml(new_elem), "<div><p/></div>");

    let head = dom.element("head");
    assert_eq!(check_tei(&mut dom, head, Some("")), head);
}

/// `test_wrap_unwanted_siblings_of_div_runs`: each run of block siblings after a div gets its
/// own wrapper, up to the next div.
#[test]
fn each_run_of_blocks_after_a_div_gets_a_wrapper() {
    let mut dom = Dom::new();
    let body =
        crate::xmlread::fromstring(&mut dom, "<body><div/><p>a</p><p>b</p><lb/><p>c</p><div/><p>d</p></body>", false)
            .unwrap();
    let first = dom.children(body)[0];
    wrap_unwanted_siblings_of_div(&mut dom, first);
    assert_eq!(
        dom.to_xml(body),
        "<body><div/><div><p>a</p><p>b</p></div><lb/><div><p>c</p></div><div/><p>d</p></body>"
    );
}

/// An XML snippet as Markdown (or plain text), stripped.
fn md(body: &str, include_formatting: bool) -> String {
    let mut dom = Dom::new();
    let tree = crate::xmlread::fromstring(&mut dom, body, false).unwrap();
    xml_to_text(&mut dom, Some(tree), include_formatting).trim().to_owned()
}

/// The fork's `unit_tests.py`, `test_markdown_link_angle_bracket_targets`: a '<' or '>' in a
/// link or image target stays inside the angle-bracket destination.
#[test]
fn markdown_link_angle_bracket_targets() {
    assert_eq!(md_link("t", Some("http://x.com/a>b"), false), "[t](<http://x.com/a\\>b>)");
    assert_eq!(md_link("t", Some("http://x.com/a>b"), true), "![t](<http://x.com/a\\>b>)");
    assert_eq!(md_link("t", Some("http://x.com/a<b"), false), "[t](<http://x.com/a\\<b>)");
    assert_eq!(md_link("t", Some("http://x.com/a<b"), true), "![t](<http://x.com/a\\<b>)");
    assert_eq!(md_link("t", Some("http://x.com/a<b>c"), false), "[t](<http://x.com/a\\<b\\>c>)");
    assert_eq!(md_link("t", Some("http://x.com/a<b>c"), true), "![t](<http://x.com/a\\<b\\>c>)");
    assert_eq!(md_link("t", Some("http://x.com/a b>c"), false), "[t](<http://x.com/a b\\>c>)");
    assert_eq!(md_link("t", Some("http://x.com/a b>c"), true), "![t](<http://x.com/a b\\>c>)");
    assert_eq!(md_link("t", Some("http://x.com/end>"), false), "[t](<http://x.com/end\\>>)");
    assert_eq!(md_link("t", Some("http://x.com/end>"), true), "![t](<http://x.com/end\\>>)");
    assert_eq!(md_link("t", Some("<start.example/p"), false), "[t](<\\<start.example/p>)");
    assert_eq!(md_link("t", Some("<start.example/p"), true), "![t](<\\<start.example/p>)");
    assert_eq!(md_link("t", Some("http://x.com/a\\>b"), false), "[t](<http://x.com/a\\\\\\>b>)");
    assert_eq!(md_link("t", Some("http://x.com/a\\>b"), true), "![t](<http://x.com/a\\\\\\>b>)");
    assert_eq!(md_link("t", Some("http://x.com/a>>b"), false), "[t](<http://x.com/a\\>\\>b>)");
    assert_eq!(md_link("t", Some("http://x.com/a>>b"), true), "![t](<http://x.com/a\\>\\>b>)");
    assert_eq!(md_link("t", Some(">x.com/p"), false), "[t](<\\>x.com/p>)");
    assert_eq!(md_link("t", Some(">x.com/p"), true), "![t](<\\>x.com/p>)");
    assert_eq!(md_link("t", Some("http://x.com/<>"), false), "[t](<http://x.com/\\<\\>>)");
    assert_eq!(md_link("t", Some("http://x.com/<>"), true), "![t](<http://x.com/\\<\\>>)");
    assert_eq!(md_link("t", Some("http://x.com/a b/c"), false), "[t](<http://x.com/a b/c>)");
    assert_eq!(md_link("t", Some("http://x.com/a b/c"), true), "![t](<http://x.com/a b/c>)");
    assert_eq!(md_link("t", Some("http://x.com/a(b)"), false), "[t](<http://x.com/a(b)>)");
    assert_eq!(md_link("t", Some("http://x.com/a(b)"), true), "![t](<http://x.com/a(b)>)");
    assert_eq!(md_link("t", Some("http://x.com/a)b(c"), false), "[t](<http://x.com/a)b(c>)");
    assert_eq!(md_link("t", Some("http://x.com/a)b(c"), true), "![t](<http://x.com/a)b(c>)");
    assert_eq!(md_link("t", Some("http://x.com/a(b"), false), "[t](<http://x.com/a(b>)");
    assert_eq!(md_link("t", Some("http://x.com/a(b"), true), "![t](<http://x.com/a(b>)");
    assert_eq!(md_link("t", Some("http://x.com/plain"), false), "[t](http://x.com/plain)");
    assert_eq!(md_link("t", Some("http://x.com/plain"), true), "![t](http://x.com/plain)");
    assert_eq!(md_link("t", None, false), "[t]");
    assert_eq!(md_link("t", None, true), "![t]");
    assert_eq!(md_link("a[b]c", Some("http://x.com/p>q"), false), "[a\\[b\\]c](<http://x.com/p\\>q>)");
    assert_eq!(
        md("<body><p><ref target=\"http://x.com/a&gt;b\">t</ref></p></body>", true),
        "[t](<http://x.com/a\\>b>)"
    );
    assert_eq!(md("<body><graphic src=\"http://x.com/a&lt;b\" alt=\"A\"/></body>", true), "![A](<http://x.com/a\\<b>)");
}

/// `test_ordered_list_numbering_does_not_rescan_sibling_prefixes`: the marker of the last item.
#[test]
fn the_hundredth_item_is_numbered() {
    let items: String = (0..100).map(|i| format!("<item>Entry {i}</item>")).collect();
    let mut dom = Dom::new();
    let tree =
        crate::xmlread::fromstring(&mut dom, &format!("<body><list rend=\"ol\">{items}</list></body>"), false).unwrap();
    let list = dom.children(tree)[0];
    let last = *dom.children(list).last().unwrap();
    assert_eq!(list_marker(&dom, last, true, &mut HashMap::new()), "100. ");
    assert_eq!(list_marker(&dom, last, false, &mut HashMap::new()), "- ");
}
