use super::*;

#[test]
fn invalid_characters_and_references_to_them_go() {
    assert_eq!(
        repair("a\u{1}b&#1;c&#12d&#x0C;e&#13;f&#65;&#123;&#0;"),
        "abcd\u{0}e&#13;f&#65;&#123;".replace('\u{0}', "")
    );
    assert_eq!(repair("plain"), "plain");
}

#[test]
fn a_page_loads_without_comments_and_with_noscript_elements() {
    let mut dom = Dom::new();
    let root = load_html(&mut dom, "<!doctype html><html><head><title>T</title></head><body><!-- c --><p>x</p><noscript><img src=\"a.jpg\"></noscript><svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"><foreignObject/></svg></body></html>").unwrap();
    assert_eq!(dom.tag(root), "html");
    let markup = dom.to_markup(root);
    assert!(markup.contains("<body><p>x</p><noscript><img src=\"a.jpg\"></img></noscript>"), "{markup}");
    assert!(
        markup.contains("<svg xmlns=\"http://www.w3.org/2000/svg\" viewbox=\"0 0 1 1\"><foreignobject>"),
        "{markup}"
    );
    // No "html" at the start and almost nothing parsed: no document.
    assert!(load_html(&mut dom, "just text").is_none());
    assert!(load_html(&mut dom, "<div>one block</div>").is_none());
    assert!(load_html(&mut dom, "<p>a</p><p>b</p><p>c</p>").is_some());
}

#[test]
fn a_noscript_in_the_head_leaves_the_head_going() {
    let mut dom = Dom::new();
    let root = load_html(&mut dom, "<html><head><title>T</title><noscript><img src=\"p.gif\"></noscript><meta name=\"a\" content=\"b\"></head><body><p>x</p><p>y</p></body></html>").unwrap();
    let markup = dom.to_markup(root);
    assert!(markup.contains("<head><title>T</title><noscript><img src=\"p.gif\"></img></noscript><meta name=\"a\" content=\"b\"></meta></head>"), "{markup}");
}

#[test]
fn a_noscript_in_the_body_holds_its_elements_until_they_close() {
    let mut dom = Dom::new();
    let root = load_html(&mut dom, "<html><head><title>T</title></head><body><noscript><div id=\"n\"></noscript><p>x</p></div></noscript><p>y</p></body></html>").unwrap();
    let markup = dom.to_markup(root);
    assert!(markup.contains("<body><noscript><div id=\"n\"><p>x</p></div></noscript><p>y</p></body>"), "{markup}");
}

#[test]
fn a_template_holds_its_content() {
    let mut dom = Dom::new();
    let root = load_html(&mut dom, "<html><head><title>T</title></head><body><p>x</p><template id=\"t\"><div><p>Cookie banner</p></div>tail</template><p>y</p></body></html>").unwrap();
    let markup = dom.to_markup(root);
    assert!(markup.contains("<template id=\"t\"><div><p>Cookie banner</p></div>tail</template>"), "{markup}");
}

#[test]
fn a_select_holds_its_options_only() {
    let mut dom = Dom::new();
    let root = load_html(&mut dom, "<html><head><title>T</title></head><body><select><option><a href=\"\">ALL</option><option>B</option></select><div><p>text</p></div></body></html>").unwrap();
    let markup = dom.to_markup(root);
    assert!(
        markup.contains("<select><option>ALL</option><option>B</option></select><div><p>text</p></div>"),
        "{markup}"
    );
}
