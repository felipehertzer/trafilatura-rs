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
fn a_select_holds_what_is_written_in_it() {
    let mut dom = Dom::new();
    let root = load_html(&mut dom, "<html><head><title>T</title></head><body><select><option><a href=\"\">ALL</option><option>B</option></select><div><p>text</p></div></body></html>").unwrap();
    let markup = dom.to_markup(root);
    assert!(
        markup
            .contains("<select><option><a href=\"\">ALL</a></option><option>B</option></select><div><p>text</p></div>"),
        "{markup}"
    );
}

/// The body of a page, as markup.
fn body(page: &str) -> String {
    let mut dom = Dom::new();
    let root = fromstring(&mut dom, page).unwrap();
    let body = dom.children(root).iter().copied().find(|child| dom.is(*child, "body")).unwrap();
    dom.to_markup(body)
}

#[test]
fn elements_nest_as_libxml2_nests_them() {
    // a start tag closes the current element only: a div stays in a paragraph when a link is open
    assert_eq!(
        body("<html><body><p><a href=\"x\"><div>Local</div></a></p></body></html>"),
        "<body><p><a href=\"x\"><div>Local</div></a></p></body>"
    );
    assert_eq!(body("<html><body><p>a<b>b<p>c</p></body></html>"), "<body><p>a<b>b</b></p><p>c</p></body>");
    // an end tag leaves an element that ranks higher open, stray end tags go
    assert_eq!(
        body("<html><body><aside><div>x</aside>y</div>z</body></html>"),
        "<body><aside><div>xy</div>z</aside></body>"
    );
    assert_eq!(body("<html><body><b><div>x</b>y</div>z</body></html>"), "<body><b><div>xy</div>z</b></body>");
    assert_eq!(body("<html><body>a</br>b</p>c<p>d</body></html>"), "<body>abc<p>d</p></body>");
    // written as empty, an element closes; HTML 4's empty elements only are void
    assert_eq!(body("<html><body><div/>x<span/>y</body></html>"), "<body><div></div>x<span></span>y</body>");
    assert_eq!(body("<html><body><source>a<img>b</body></html>"), "<body><source>a<img></img>b</source></body>");
    // no foster parenting, no table sections made
    assert_eq!(
        body("<html><body><table>t<tr><td>d</td></tr></table></body></html>"),
        "<body><table>t<tr><td>d</td></tr></table></body>"
    );
    // raw text
    assert_eq!(
        body("<html><body><title><b>x</b></title><xmp><i>y</i></xmp></body></html>"),
        "<body><title>&lt;b&gt;x&lt;/b&gt;</title><xmp>&lt;i&gt;y&lt;/i&gt;</xmp></body>"
    );
}

#[test]
fn the_head_and_body_come_as_libxml2_makes_them() {
    let page = |html: &str| {
        let mut dom = Dom::new();
        let root = fromstring(&mut dom, html).unwrap();
        dom.to_markup(root)
    };
    // elements libxml2 does not know keep the head open
    assert_eq!(
        page("<html><head><title>t</title><header>h</header><meta name=\"a\"><p>x</p></html>"),
        "<html><head><title>t</title><header>h</header><meta name=\"a\"></meta></head><body><p>x</p></body></html>"
    );
    // between head and body, head content goes to the html element; text ends the head
    assert_eq!(
        page("<html><head><title>t</title></head><meta name=\"a\"><p>x</p></html>"),
        "<html><head><title>t</title></head><meta name=\"a\"></meta><body><p>x</p></body></html>"
    );
    assert_eq!(
        page("<html><head><title>t</title>text<p>x</p></html>"),
        "<html><head><title>t</title></head><body>text<p>x</p></body></html>"
    );
    // a second body after the first one closed is an element of its own; html and body tags inside
    // the body are dropped with their attributes
    assert_eq!(
        page("<html><body><p>x</p></body><body class=\"again\">y</body></html>"),
        "<html><body><p>x</p></body><body class=\"again\">y</body></html>"
    );
    assert_eq!(
        page("<html><body><div>x</div><html lang=\"en\"><body class=\"c\">y</body></html>"),
        "<html><body><div>x</div>y</body></html>"
    );
    // what follows the html element is another root, left aside
    assert_eq!(page("<html><body><p>x</p></body></html>tail<div>after</div>"), "<html><body><p>x</p></body></html>");
    // names are cut at 100 bytes
    let long = "a".repeat(150);
    assert_eq!(
        body(&format!("<html><body><div {long}=\"1\">x</div></body></html>")),
        format!("<body><div {}=\"1\">x</div></body>", &long[..100])
    );
}

#[test]
fn head_elements_that_are_no_head_content_move_to_the_body() {
    let load = |html: &str| {
        let mut dom = Dom::new();
        let root = load_html(&mut dom, html).unwrap();
        dom.to_markup(root)
    };
    assert_eq!(
        load(
            "<html><head><title>t</title><svg><path/></svg><meta name=\"m\"><ins>i</ins></head><body class=\"b\">lead<p>x</p></body></html>"
        ),
        "<html><head><title>t</title><meta name=\"m\"></meta></head><body class=\"b\"><svg><path></path></svg><ins>i</ins>lead<p>x</p></body></html>"
    );
    // text in the head ends it: the body is implied there, the body tag dropped
    assert_eq!(
        load(
            "<html><head><title>t</title><svg><path/></svg><meta name=\"m\"><ins>i</ins>after</head><body class=\"b\">lead<p>x</p></body></html>"
        ),
        "<html><head><title>t</title><meta name=\"m\"></meta></head><body><svg><path></path></svg><ins>i</ins>afterlead<p>x</p></body></html>"
    );
}

#[test]
fn parsing_stops_past_256_open_elements() {
    let page = |divs: usize, inside: &str| {
        format!("<html><body>{}deep{inside}{}after</body></html>", "<div>".repeat(divs), "</div>".repeat(divs))
    };
    let text = |html: &str| {
        let mut dom = Dom::new();
        let root = fromstring(&mut dom, html).unwrap();
        dom.itertext(root).concat()
    };
    assert!(text(&page(254, "")).contains("deepafter"));
    let cut = text(&page(254, "<img src=\"x\">"));
    assert!(cut.contains("deep") && !cut.contains("after"));
    assert!(!text(&page(255, "")).contains("deep"));
    // a start tag closing the current element first stays within the limit
    assert!(
        text(&format!("<html><body>{}<p>a<p>b</p>{}after</body></html>", "<div>".repeat(253), "</div>".repeat(253)))
            .contains("after")
    );
}
