//! The fork's `tests/xml_tei_tests.py`: the conversion to TEI.
//!
//! `test_sanity` and `test_wrap_unwanted_siblings_of_div_runs` call private helpers: they are in
//! `src/xmlout/tests.rs`. lxml's `fromstring` is `xmlread::fromstring` (a namespace declaration
//! stays an `xmlns` attribute, so `{*}name` paths are plain names here); `tostring` is
//! `Dom::to_xml`; an element compared by identity is compared as a node.

mod common;

use trafilatura::settings::Document;
use trafilatura::tree::{Dom, Node};
use trafilatura::xmlout::{check_tei, replace_element_text, validate_tei, write_fullheader};
use trafilatura::{Format, xmlread};

fn xml(dom: &mut Dom, text: &str) -> Node {
    xmlread::fromstring(dom, text, false).unwrap()
}

/// The first element of the tag below `node` (`.//tag`).
fn find(dom: &Dom, node: Node, tag: &str) -> Option<Node> {
    dom.descendants(node).into_iter().find(|elem| dom.is(*elem, tag))
}

fn tags(dom: &Dom, node: Node) -> Vec<String> {
    dom.iter(node).into_iter().map(|elem| dom.tag(elem).to_owned()).collect()
}

/// Tag, text and tail of each element.
fn parts(dom: &Dom, elems: Vec<Node>) -> Vec<(String, Option<String>, Option<String>)> {
    elems
        .into_iter()
        .map(|elem| (dom.tag(elem).to_owned(), dom.text(elem).map(str::to_owned), dom.tail(elem).map(str::to_owned)))
        .collect()
}

fn part(tag: &str, text: Option<&str>, tail: Option<&str>) -> (String, Option<String>, Option<String>) {
    (tag.to_owned(), text.map(str::to_owned), tail.map(str::to_owned))
}

fn attrs(dom: &Dom, node: Node) -> Vec<(String, String)> {
    let mut found = dom.attrs(node).to_vec();
    found.sort();
    found
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    found.sort();
    found
}

/// The children of the publicationStmt in the header's fileDesc.
fn publication_children(dom: &Dom, header: Node) -> (Vec<String>, Node) {
    let file_desc = find(dom, header, "fileDesc").unwrap();
    let statement = dom.children(file_desc).iter().copied().find(|child| dom.is(*child, "publicationStmt")).unwrap();
    (dom.children(statement).iter().map(|child| dom.tag(*child).to_owned()).collect(), statement)
}

fn header_of(document: &Document) -> (Dom, Node) {
    let mut dom = Dom::new();
    let tei = dom.element("TEI");
    dom.set(tei, "xmlns", "http://www.tei-c.org/ns/1.0");
    let header = write_fullheader(&mut dom, tei, document);
    (dom, header)
}

#[test]
fn publisher_added_before_availability_in_publication_stmt() {
    let cat = vec!["cat".to_owned()];
    let with = |sitename: Option<&str>, hostname: Option<&str>, license: Option<&str>| Document {
        sitename: sitename.map(str::to_owned),
        hostname: hostname.map(str::to_owned),
        license: license.map(str::to_owned),
        categories: cat.clone(),
        tags: cat.clone(),
        ..Document::default()
    };
    for (document, publisher) in [
        (with(Some("The Publisher"), None, Some("CC BY-SA 4.0")), "The Publisher"),
        (with(None, Some("example.org"), Some("CC BY-SA 4.0")), "example.org"),
        (with(Some("Example"), Some("example.org"), Some("CC BY-SA 4.0")), "Example (example.org)"),
        // no publisher: "N/A"
        (with(None, None, Some("CC BY-SA 4.0")), "N/A"),
    ] {
        let (dom, header) = header_of(&document);
        let (children, statement) = publication_children(&dom, header);
        assert_eq!(children, ["publisher", "availability"]);
        assert_eq!(dom.text(dom.children(statement)[0]), Some(publisher));
    }
    // no license, add nothing
    let (dom, header) = header_of(&with(None, None, None));
    assert_eq!(publication_children(&dom, header).0, ["p"]);
}

#[test]
fn one_term_per_category_and_tag() {
    let document = Document {
        categories: vec!["Politics".to_owned(), "World".to_owned()],
        tags: vec!["Smith, John".to_owned(), "Doe, Jane".to_owned()],
        ..Document::default()
    };
    let (dom, header) = header_of(&document);
    let keywords = find(&dom, find(&dom, header, "textClass").unwrap(), "keywords").unwrap();
    let terms: Vec<(String, String)> = dom
        .children(keywords)
        .iter()
        .map(|term| (dom.get_or_empty(*term, "type").to_owned(), dom.text_or_empty(*term).to_owned()))
        .collect();
    assert_eq!(
        terms,
        [("categories", "Politics"), ("categories", "World"), ("tags", "Smith, John"), ("tags", "Doe, Jane")]
            .map(|(kind, text)| (kind.to_owned(), text.to_owned()))
    );
}

/// `check_tei(fromstring(text))`: the tags below the first div, the body as XML.
fn cleaned_tags(text: &str) -> Vec<String> {
    let mut dom = Dom::new();
    let doc = xml(&mut dom, text);
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    let div = find(&dom, cleaned, "div").unwrap();
    tags(&dom, div)
}

fn cleaned_body(text: &str) -> String {
    let mut dom = Dom::new();
    let doc = xml(&mut dom, text);
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    let body = find(&dom, cleaned, "body").unwrap();
    dom.to_xml(body)
}

#[test]
fn unwanted_siblings_of_div_removed() {
    let t = |text: &str| format!("<TEI><text><body>{text}</body></text></TEI>");
    assert_eq!(cleaned_tags(&t("<div><div><p>text1</p></div><p>text2</p></div>")), ["div", "div", "p", "div", "p"]);
    assert_eq!(
        cleaned_body(&t("<div><div><p>text1</p></div><p>text2</p></div>")),
        "<body><div><div><p>text1</p></div><div><p>text2</p></div></div></body>"
    );
    assert_eq!(
        cleaned_tags(&t("<div><div/><list><item>text</item></list></div>")),
        ["div", "div", "div", "list", "item"]
    );
    assert_eq!(
        cleaned_tags(&t("<div><div/><table><row><cell>text</cell></row></table></div>")),
        ["div", "div", "div", "table", "row", "cell"]
    );
    assert_eq!(
        cleaned_body(&t("<div><p>text1</p><div/><div/><p>text2</p></div>")),
        "<body><div><p>text1</p><div/><div/><div><p>text2</p></div></div></body>"
    );
    assert_eq!(
        cleaned_tags(&t("<div><div><p>text1</p></div><p>text2</p><p>text3</p></div>")),
        ["div", "div", "p", "div", "p", "p"]
    );
    assert_eq!(
        cleaned_tags(&t("<div><p>text1</p><div/><p>text2</p><div/><p>text3</p></div>")),
        ["div", "p", "div", "div", "p", "div", "div", "p"]
    );
    assert_eq!(
        cleaned_tags(&t("<div><p>text1</p><div/><p>text2</p><div/><list/></div>")),
        ["div", "p", "div", "div", "p", "div", "div", "list"]
    );
    assert_eq!(
        cleaned_body(&t("<div><p/><div/><p>text1</p><ab/><p>text2</p></div>")),
        "<body><div><p/><div/><div><p>text1</p><ab/><p>text2</p></div></div></body>"
    );
    assert_eq!(cleaned_body(&t("<div><div/><ab/></div>")), "<body><div><div/><div><ab/></div></div></body>");
    assert_eq!(cleaned_tags(&t("<div><div/><quote>text</quote></div>")), ["div", "div", "div", "quote"]);
    assert_eq!(cleaned_tags(&t("<div><div/><lb/></div>")), ["div", "div", "lb"]);
    assert_eq!(cleaned_tags(&t("<div><div/><ab/></div>")), ["div", "div", "div", "ab"]);
    assert_eq!(
        cleaned_body(&t("<div><div><p>text1</p></div><list/><ul><li>text2</li></ul></div>")),
        "<body><div><div><p>text1</p></div><div><list/><p>text2</p></div></div></body>"
    );
    assert_eq!(
        cleaned_body(&t("<div><div><p>text1</p></div><ul><li>text2</li></ul><list/></div>")),
        "<body><div><div><p>text1 text2</p></div><div><list/></div></div></body>"
    );
    let unchanged = "<TEI><text><body><div><p/><div/></div></body></text></TEI>";
    let mut dom = Dom::new();
    let doc = xml(&mut dom, unchanged);
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    assert_eq!(dom.to_xml(cleaned), unchanged);
    assert_eq!(cleaned_tags(&t("<div><div/><lb/>tail</div>")), ["div", "div", "div", "p"]);
}

#[test]
fn tail_on_p_like_elements_removed() {
    let mut dom = Dom::new();
    let doc = xml(
        &mut dom,
        "
    <TEI><text><body>
      <div>
        <p>text</p>former link
        <p>more text</p>former span
        <p>even more text</p>another span
      </div>
    </body></text></TEI>",
    );
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    let paragraphs: Vec<(Option<String>, Option<String>)> = dom
        .iter_tags(cleaned, &["p"])
        .into_iter()
        .map(|p| (dom.text(p).map(str::to_owned), dom.tail(p).map(str::to_owned)))
        .collect();
    assert_eq!(
        paragraphs,
        [
            (Some("text former link".to_owned()), None),
            (Some("more text former span".to_owned()), None),
            (Some("even more text another span".to_owned()), None)
        ]
    );
    let below_div = |text: &str| {
        let mut dom = Dom::new();
        let doc = xml(&mut dom, text);
        let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
        let div = find(&dom, cleaned, "div").unwrap();
        parts(&dom, dom.descendants(div))
    };
    assert_eq!(
        below_div("<TEI><text><body><div><head>title</head>some text<p>article</p></div></body></text></TEI>"),
        [part("ab", Some("title"), None), part("p", Some("some text"), None), part("p", Some("article"), None)]
    );
    assert_eq!(
        below_div("<TEI><text><body><div><ab>title</ab>tail<p>more text</p></div></body></text></TEI>"),
        [part("ab", Some("title"), None), part("p", Some("tail"), None), part("p", Some("more text"), None)]
    );
    assert_eq!(
        below_div("<TEI><text><body><div><p>text</p><lb/>tail</div></body></text></TEI>"),
        [part("p", Some("text"), None), part("p", Some("tail"), None)]
    );
    let mut dom = Dom::new();
    let doc = xml(&mut dom, "<TEI><text><body><div><p/>tail</div></body></text></TEI>");
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    let paragraph = find(&dom, cleaned, "p").unwrap();
    assert_eq!(parts(&dom, dom.iter(paragraph)), [part("p", Some("tail"), None)]);
    let mut dom = Dom::new();
    let doc = xml(&mut dom, "<TEI><text><body><div><p/>tail1<ab/>tail2<ab/>tail3</div></body></text></TEI>");
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    let texts: Vec<&str> =
        dom.iter(cleaned).into_iter().filter_map(|elem| dom.text(elem)).filter(|t| !t.is_empty()).collect();
    assert_eq!(texts, ["tail1", "tail2", "tail3"]);
}

/// `check_tei(fromstring(text))` and the tag, text and tail of every element of the result.
fn cleaned_parts(text: &str, below: Option<&str>) -> Vec<(String, Option<String>, Option<String>)> {
    let mut dom = Dom::new();
    let doc = xml(&mut dom, text);
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    let start = match below {
        Some(tag) => find(&dom, cleaned, tag).unwrap(),
        None => cleaned,
    };
    parts(&dom, dom.iter(start))
}

#[test]
fn head_with_children_converted_to_ab() {
    let mut dom = Dom::new();
    let doc = xml(&mut dom, "<text><head>heading</head><p>some text</p></text>");
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    let found: Vec<(String, Option<String>)> = dom
        .iter(cleaned)
        .into_iter()
        .map(|child| (dom.tag(child).to_owned(), dom.text(child).map(str::to_owned)))
        .collect();
    assert_eq!(
        found,
        [
            ("text".to_owned(), None),
            ("ab".to_owned(), Some("heading".to_owned())),
            ("p".to_owned(), Some("some text".to_owned()))
        ]
    );
    assert_eq!(
        cleaned_parts("<text><head><p>text</p></head></text>", None),
        [part("text", None, None), part("ab", Some("text"), None)]
    );
    assert_eq!(
        cleaned_parts("<text><head><p>first</p><p>second</p><p>third</p></head></text>", None),
        [
            part("text", None, None),
            part("ab", Some("first"), None),
            part("lb", None, Some("second")),
            part("lb", None, Some("third"))
        ]
    );
    assert_eq!(
        cleaned_parts(
            "<text><head><p>first</p><list><item>text</item></list><p>second</p><p>third</p></head></text>",
            None
        ),
        [
            part("text", None, None),
            part("ab", Some("first"), None),
            part("list", None, Some("second")),
            part("item", Some("text"), None),
            part("lb", None, Some("third"))
        ]
    );
    assert_eq!(
        cleaned_parts("<text><head><list><item>text1</item></list><p>text2</p></head></text>", None),
        [
            part("text", None, None),
            part("ab", None, None),
            part("list", None, Some("text2")),
            part("item", Some("text1"), None)
        ]
    );
    let first_attrs = |text: &str| {
        let mut dom = Dom::new();
        let doc = xml(&mut dom, text);
        let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
        attrs(&dom, dom.children(cleaned)[0])
    };
    assert_eq!(first_attrs("<text><head>heading</head><p>some text</p></text>"), pairs(&[("type", "header")]));
    assert_eq!(
        first_attrs("<text><head rend='h3'>heading</head><p>some text</p></text>"),
        pairs(&[("type", "header"), ("rend", "h3")])
    );
    let mut dom = Dom::new();
    let doc = xml(&mut dom, "<TEI><teiheader/><text><body><head><p>text</p></head></body></text></TEI>");
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    let ab = find(&dom, cleaned, "ab").unwrap();
    assert_eq!(dom.text(ab), Some("text"));
    assert_eq!(attrs(&dom, ab), pairs(&[("type", "header")]));
    assert_eq!(
        cleaned_parts("<text><body><head>text1<p>text2</p></head></body></text>", Some("ab")),
        [part("ab", Some("text1"), None), part("lb", None, Some("text2"))]
    );
    assert_eq!(
        cleaned_parts(
            "<text>
            <body>
                <head>text1
                    <p>text2</p>
                </head>
            </body>
        </text>
    ",
            Some("ab")
        ),
        [part("ab", Some("text1"), None), part("lb", None, Some("text2"))]
    );
    assert_eq!(
        cleaned_parts(
            "<TEI><text><body><head><list><item>text1</item></list><p>text2</p></head>tail</body></text></TEI>",
            Some("body")
        ),
        [
            part("body", None, None),
            part("ab", None, None),
            part("list", None, Some("text2")),
            part("item", Some("text1"), None),
            part("p", Some("tail"), None)
        ]
    );
}

/// `check_tei(xml)` then the tag, text and stripped tail of its p and ab elements.
fn p_and_ab(text: &str, blank_removed: bool, stripped_tails: bool) -> Vec<(String, Option<String>, Option<String>)> {
    let mut dom = Dom::new();
    let doc = xmlread::fromstring(&mut dom, text, blank_removed).unwrap();
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    dom.iter_tags(cleaned, &["p", "ab", "item"])
        .into_iter()
        .filter(|elem| dom.tag(*elem) != "item" || blank_removed)
        .map(|elem| {
            let tail = dom.tail(elem).map(|tail| if stripped_tails { tail.trim().to_owned() } else { tail.to_owned() });
            (dom.tag(elem).to_owned(), dom.text(elem).map(str::to_owned), tail)
        })
        .collect()
}

#[test]
fn ab_with_p_parent_resolved() {
    let mut dom = Dom::new();
    let doc = xml(&mut dom, "<text><p><head>text1</head></p></text>");
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    assert!(find(&dom, cleaned, "ab").is_some());
    assert!(find(&dom, cleaned, "p").is_none());

    let mut dom = Dom::new();
    let doc = xml(&mut dom, "<body><p>text1<head>text2</head></p></body>");
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    let ab = find(&dom, cleaned, "ab").unwrap();
    assert_eq!(dom.tag(dom.parent(ab).unwrap()), "body");
    assert_eq!(dom.text(ab), Some("text2"));

    let mut dom = Dom::new();
    let doc = xml(&mut dom, "<TEI><text><body><p><head>text1</head></p>text2</body></text></TEI>");
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    assert_eq!(dom.text(find(&dom, cleaned, "ab").unwrap()), Some("text1"));
    assert_eq!(dom.text(find(&dom, cleaned, "p").unwrap()), Some("text2"));

    let mut dom = Dom::new();
    let doc = xml(&mut dom, "<text><p><head rend='h3'>text</head></p></text>");
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    let ab = dom.children(cleaned).iter().copied().find(|child| dom.is(*child, "ab")).unwrap();
    assert_eq!(attrs(&dom, ab), pairs(&[("type", "header"), ("rend", "h3")]));

    assert_eq!(
        cleaned_parts("<text><p><head>text1</head><list/><head>text2</head></p></text>", None),
        [
            part("text", None, None),
            part("ab", Some("text1"), None),
            part("p", None, None),
            part("list", None, None),
            part("ab", Some("text2"), None)
        ]
    );

    let mut dom = Dom::new();
    let doc = xml(&mut dom, "<TEI><text><body><p><head>text1</head>text2</p></body></text></TEI>");
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    assert_eq!(dom.text(find(&dom, cleaned, "p").unwrap()), Some("text2"));

    let mut dom = Dom::new();
    let doc = xml(&mut dom, "<TEI><text><body><p>text0<head>text1</head>text2</p></body></text></TEI>");
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    let ab = find(&dom, cleaned, "ab").unwrap();
    assert_eq!(dom.text(dom.next(ab).unwrap()), Some("text2"));

    let mut dom = Dom::new();
    let doc = xml(&mut dom, "<TEI><text><body><p>text0<list/><head>text1</head>text2</p>text3</body></text></TEI>");
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    assert!(dom.to_xml(cleaned).contains("text2"));
    let paragraph_list = dom
        .iter_tags(cleaned, &["list"])
        .into_iter()
        .any(|list| dom.parent(list).is_some_and(|parent| dom.is(parent, "p")));
    assert!(paragraph_list);

    assert_eq!(
        p_and_ab(
            "
    <TEI>
      <text><body>
        <p>text1<head>text2</head>text3
          <head>text4</head>text5
        </p>
      </body></text>
    </TEI>",
            false,
            true
        ),
        [
            part("p", Some("text1"), Some("")),
            part("ab", Some("text2"), None),
            part("p", Some("text3"), None),
            part("ab", Some("text4"), None),
            part("p", Some("text5"), None)
        ]
    );
    assert_eq!(
        p_and_ab(
            "
    <TEI>
      <text>
        <body>
          <p>text0<head>text1</head>
            <list>
              <item>text2</item>
            </list>
            <head>text3</head>text4
          </p>
        </body>
      </text>
    </TEI>",
            false,
            true
        ),
        [
            part("p", Some("text0"), Some("")),
            part("ab", Some("text1"), Some("")),
            part("p", None, None),
            part("ab", Some("text3"), None),
            part("p", Some("text4"), None)
        ]
    );
    assert_eq!(
        p_and_ab("<TEI><text><body><p>text0<head>text1</head></p>text2</body></text></TEI>", false, false),
        [part("p", Some("text0"), None), part("ab", Some("text1"), None), part("p", Some("text2"), None)]
    );
    assert_eq!(
        p_and_ab(
            "<TEI><text><body><p>text1<head>text2</head>text3<head>text4</head></p></body></text></TEI>",
            false,
            false
        ),
        [
            part("p", Some("text1"), None),
            part("ab", Some("text2"), None),
            part("p", Some("text3"), None),
            part("ab", Some("text4"), None)
        ]
    );
    let children = |text: &str| {
        let mut dom = Dom::new();
        let doc = xml(&mut dom, text);
        let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
        parts(&dom, dom.children(cleaned).to_vec())
    };
    assert_eq!(
        children("<text><head>text1</head><p>text2<head>text3</head></p></text>"),
        [part("ab", Some("text1"), None), part("p", Some("text2"), None), part("ab", Some("text3"), None)]
    );
    assert_eq!(
        children("<text><p>text1<head>text2</head></p><head>text3</head></text>"),
        [part("p", Some("text1"), None), part("ab", Some("text2"), None), part("ab", Some("text3"), None)]
    );
    let mut dom = Dom::new();
    let doc = xmlread::fromstring(
        &mut dom,
        "
        <text>
            <head>text1<p>text2</p></head>
            <p>text3<head>text4</head></p>
        </text>",
        true,
    )
    .unwrap();
    let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
    assert_eq!(
        parts(&dom, dom.iter(cleaned)),
        [
            part("text", None, None),
            part("ab", Some("text1"), None),
            part("lb", None, Some("text2")),
            part("p", Some("text3"), None),
            part("ab", Some("text4"), None)
        ]
    );
    assert_eq!(
        p_and_ab(
            "
        <TEI>
        <text>
          <body>
            <p>text1<head>
                    <list>
                        <item>text2</item>
                    </list>
                </head>
            text3
            </p>
          </body>
        </text>
        </TEI>
        ",
            true,
            false
        ),
        [
            part("p", Some("text1"), None),
            part("ab", None, None),
            part("item", Some("text2"), None),
            part("p", Some("text3"), None)
        ]
    );
}

#[test]
fn handling_of_text_content_in_div() {
    let first_p_text = |text: &str| {
        let mut dom = Dom::new();
        let doc = xml(&mut dom, text);
        let cleaned = check_tei(&mut dom, doc, Some("fake_url"));
        dom.text(find(&dom, cleaned, "p").unwrap()).map(str::to_owned)
    };
    assert_eq!(first_p_text("<TEI><text><body><div>text<head/></div></body></text></TEI>").as_deref(), Some("text"));
    assert_eq!(
        first_p_text("<TEI><text><body><div>text1<p>text2</p></div></body></text></TEI>").as_deref(),
        Some("text1 text2")
    );
    assert_eq!(first_p_text("<TEI><text><body><div>text<p/></div></body></text></TEI>").as_deref(), Some("text"));
    assert_eq!(first_p_text("<TEI><text><body><div><p/></div>tail</body></text></TEI>").as_deref(), Some("tail"));
}

#[test]
fn replace_element_text_renders_markdown() {
    let mut dom = Dom::new();
    let element = |dom: &mut Dom, tag: &str, text: &str, attrs: &[(&str, &str)]| {
        let elem = dom.element(tag);
        dom.set_text(elem, Some(text.to_owned()));
        for (key, value) in attrs {
            dom.set(elem, key, value);
        }
        elem
    };
    let head = element(&mut dom, "head", "Title", &[("rend", "h1")]);
    assert_eq!(replace_element_text(&mut dom, head, true, false), "# Title");
    let hi = element(&mut dom, "hi", "Text", &[("rend", "#b")]);
    assert_eq!(replace_element_text(&mut dom, hi, true, false), "**Text**");
    // the list marker is added by the serializer
    let item = element(&mut dom, "item", "Test text", &[]);
    assert_eq!(replace_element_text(&mut dom, item, true, false), "Test text");
    let link = element(&mut dom, "ref", "Link", &[("target", "https://example.com")]);
    assert_eq!(replace_element_text(&mut dom, link, true, false), "[Link](https://example.com)");
    let bare = element(&mut dom, "ref", "Link", &[]);
    assert_eq!(replace_element_text(&mut dom, bare, true, false), "[Link]");
}

/// Merging an invalid element into its list item must not inject a markdown list marker into the
/// TEI tree.
#[test]
fn no_markdown_marker_in_merged_item_content() {
    let mut dom = Dom::new();
    let doc = xml(&mut dom, "<TEI><text><body><div><list><item><foo>bar</foo></item></list></div></body></text></TEI>");
    check_tei(&mut dom, doc, None);
    assert!(dom.to_xml(doc).ends_with("<list><item>bar</item></list></div></body></text></TEI>"));
}

/// TEI requires a url attribute on graphic: the image source must not be dropped.
#[test]
fn graphic_src_converted_to_url() {
    let html = r#"<html><body><article>
    <p>A first paragraph that is long enough to be kept as the main text of the article.</p>
    <p>See the chart <img src="https://example.org/chart.png" alt="A chart"> for details.</p>
    </article></body></html>"#;
    let result = common::extract(html, |args| {
        args.output_format = Format::XmlTei;
        args.include_images = true;
    })
    .unwrap();
    assert!(result.contains(r#"<graphic url="https://example.org/chart.png"/>"#), "{result}");
    let mut dom = Dom::new();
    let doc = xml(&mut dom, &result);
    assert!(validate_tei(&dom, doc));
}

#[test]
fn space_before_inline_element_in_head() {
    // a heading turned into <ab> keeps the space between its text and an inline child
    let html = r#"<html><body><article>
    <h2>The <em>best</em> option</h2>
    <p>A first paragraph that is long enough to be kept as the main text of the article.</p>
    <h2>Read the <a href="https://example.org/guide">guide</a></h2>
    <p>A second paragraph that is long enough to be kept as the main text of the article.</p>
    </article></body></html>"#;
    let result = common::extract(html, |args| {
        args.output_format = Format::XmlTei;
        args.include_formatting = Some(true);
        args.include_links = true;
    })
    .unwrap();
    assert!(result.contains(r##"<ab rend="h2" type="header">The <hi rend="#i">best</hi> option</ab>"##), "{result}");
    assert!(
        result.contains(
            r#"<ab rend="h2" type="header">Read the <ref target="https://example.org/guide">guide</ref></ab>"#
        ),
        "{result}"
    );
    let mut dom = Dom::new();
    let doc = xml(&mut dom, &result);
    assert!(validate_tei(&dom, doc));
}
