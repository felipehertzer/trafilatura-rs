use super::*;

fn element(dom: &mut Dom, tag: &str, text: Option<&str>) -> Node {
    let node = dom.element(tag);
    dom.set_text(node, text.map(str::to_owned));
    node
}

#[test]
fn a_lone_element_is_handed_over_as_itself() {
    let mut dom = Dom::new();
    let body = element(&mut dom, "body", Some("\n"));
    let div = element(&mut dom, "div", None);
    dom.append(body, div);
    let page_body = element(&mut dom, "body", None);
    dom.append(div, page_body);
    let paragraph = element(&mut dom, "p", Some("text"));
    dom.append(page_body, paragraph);
    let handed = handed_over(&mut dom, body);
    assert_eq!(dom.to_markup(handed), "<div><p>text</p></div>");
}

#[test]
fn a_heading_in_a_paragraph_closes_it() {
    let mut dom = Dom::new();
    let article = element(&mut dom, "div", None);
    let paragraph = element(&mut dom, "p", Some("\n "));
    dom.append(article, paragraph);
    let heading = element(&mut dom, "h2", Some("Villa"));
    dom.append(paragraph, heading);
    let handed = handed_over(&mut dom, article);
    assert_eq!(dom.to_markup(handed), "<div><p>\n </p><h2>Villa</h2></div>");
}

#[test]
fn the_handover_reads_as_libxml2_reads_markup() {
    let mut dom = Dom::new();
    let read = |dom: &mut Dom, html: &str| {
        let tree = crate::parse::fromstring(dom, html).unwrap();
        let handed = handed_over(dom, tree);
        dom.to_markup(handed)
    };
    // a cell outside a table stays a cell
    assert_eq!(
        read(&mut dom, "<table><tr><td>a</td><td>b</td></tr></table>"),
        "<table><tr><td>a</td><td>b</td></tr></table>"
    );
    let mut cells = Dom::new();
    let div = element(&mut cells, "div", None);
    for text in ["a", "b"] {
        let cell = element(&mut cells, "td", Some(text));
        cells.append(div, cell);
    }
    let handed = handed_over(&mut cells, div);
    assert_eq!(cells.to_markup(handed), "<div><td>a</td><td>b</td></div>");
    // a paragraph closes bold text, its text and what follows it coming after
    assert_eq!(read(&mut dom, "<div><b>x<p>y</p>z</b></div>"), "<div><b>x</b><p>y</p>z</div>");
    // only the current element is closed: a heading in a span stays there
    let mut nested = Dom::new();
    let div = element(&mut nested, "div", None);
    let paragraph = element(&mut nested, "p", Some("a"));
    nested.append(div, paragraph);
    let span = element(&mut nested, "span", Some("b"));
    nested.append(paragraph, span);
    let heading = element(&mut nested, "h2", Some("c"));
    nested.append(span, heading);
    nested.set_tail(heading, Some("d".to_owned()));
    let handed = handed_over(&mut nested, div);
    assert_eq!(nested.to_markup(handed), "<div><p>a<span>b<h2>c</h2>d</span></p></div>");
    // an empty element closes at once
    assert_eq!(read(&mut dom, "<div><p></p>text<p>b</p></div>"), "<div><p></p>text<p>b</p></div>");
}

#[test]
fn a_body_of_several_parts_is_a_div_or_a_span() {
    let mut dom = Dom::new();
    let body = element(&mut dom, "body", Some("lead"));
    let paragraph = element(&mut dom, "p", Some("text"));
    dom.append(body, paragraph);
    let container = handed_over(&mut dom, body);
    assert_eq!(dom.tag(container), "div");
    let inline = element(&mut dom, "body", Some("lead"));
    let bold = element(&mut dom, "b", Some("bold"));
    dom.append(inline, bold);
    let container = handed_over(&mut dom, inline);
    assert_eq!(dom.tag(container), "span");
}
