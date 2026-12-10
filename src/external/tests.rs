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
    assert_eq!(handed_over(&mut dom, body), div);
    assert_eq!(dom.to_markup(div), "<div><p>text</p></div>");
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
