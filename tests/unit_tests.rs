//! The fork's `tests/unit_tests.py`.
//!
//! Python-only mechanics and their Rust equivalents:
//! - a `None`, an integer or an object with `.data` given where text is expected (`trim(None)`,
//!   `sanitize(None)`, `load_html(123)`, `extract(None)`, a response-like object): the Rust
//!   functions take text or bytes, so empty input stands for `None` and the type errors cannot
//!   happen;
//! - a lone surrogate in a source name (`"test\udcc3this"`): Rust strings are always valid Unicode;
//! - `get_html_parser()` objects per call: the port parses without shared parser state;
//! - `Document()`'s default bodies: a Rust document has no body until an extraction gives it one,
//!   so no two documents can share one;
//! - an unknown output format raising `ValueError`: `Format::parse` gives None for it;
//! - lxml's `etree.fromstring` is `xmlread::fromstring`, `html.fromstring` is `parse::fromstring`,
//!   `tostring` is `Dom::to_xml`, `text_content()` is `Dom::text_content`.

mod common;

use trafilatura::config::Config;
use trafilatura::decoding::{detect_encoding, encoding_name};
use trafilatura::main_extractor::handle_textelem;
use trafilatura::parse::{is_dubious_html, load_html, repair_faulty_html};
use trafilatura::settings::{Document, Options};
use trafilatura::tree::{Dom, Node};
use trafilatura::utils::{line_processing, normalize_unicode, remove_control_characters, sanitize, textfilter, trim};
use trafilatura::{Args, Format, xmlread};

const RESOURCES_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/resources");

fn resource(name: &str) -> String {
    std::fs::read_to_string(format!("{RESOURCES_DIR}/{name}")).unwrap()
}

/// The settings with no minimum sizes.
fn zero_config() -> Config {
    let mut config = Config::default();
    config.set("MIN_OUTPUT_SIZE", "0");
    config.set("MIN_EXTRACTED_SIZE", "0");
    config
}

/// The settings of the test resources' `newsettings.cfg`.
fn new_config() -> Config {
    Config::from_file(format!("{RESOURCES_DIR}/newsettings.cfg")).unwrap()
}

const INTRO: &str = "enough intro text here for extraction";

/// The body in an article page, extracted with the settings without minimum sizes unless the
/// arguments set others.
fn extract_doc(body: &str, intro: bool, set: impl FnOnce(&mut Args)) -> Option<String> {
    let inner = if intro { format!("<p>{INTRO}</p>{body}") } else { body.to_owned() };
    common::extract(&format!("<html><body><article>{inner}</article></body></html>"), |args| {
        args.config = Some(zero_config());
        set(args);
    })
}

fn table_md(table: &str, set: impl FnOnce(&mut Args)) -> Option<String> {
    extract_doc(table, true, |args| {
        args.output_format = Format::Markdown;
        args.include_tables = true;
        set(args);
    })
}

fn table_txt(table: &str) -> Option<String> {
    extract_doc(table, false, |args| {
        args.output_format = Format::Txt;
        args.fast = true;
        args.include_tables = true;
    })
}

fn md_inline(body: &str, set: impl FnOnce(&mut Args)) -> String {
    extract_doc(body, true, |args| {
        args.output_format = Format::Markdown;
        args.include_formatting = Some(true);
        set(args);
    })
    .unwrap_or_default()
}

/// An XML snippet as Markdown (or plain text), stripped.
fn md(body: &str, include_formatting: bool) -> String {
    let mut dom = Dom::new();
    let tree = xmlread::fromstring(&mut dom, body, false).unwrap();
    trafilatura::xmlout::xml_to_text(&mut dom, Some(tree), include_formatting).trim().to_owned()
}

fn options() -> Options {
    Options::default()
}

#[test]
fn trim_and_filters() {
    assert_eq!(trim("\tTest  "), "Test");
    assert_eq!(trim("\t\tTest  Test\r\n"), "Test Test");
    // a None input gives an empty string: empty text here
    assert_eq!(trim(""), "");
    let mut dom = Dom::new();
    let elem = dom.element("body");
    dom.set_text(elem, Some("Test Text".to_owned()));
    assert!(!textfilter(&dom, elem));
    dom.set_text(elem, Some("Instagram".to_owned()));
    assert!(textfilter(&dom, elem));
    dom.set_text(elem, Some("\t\t".to_owned()));
    assert!(textfilter(&dom, elem));
    // non-breaking spaces
    assert_eq!(sanitize("Test&nbsp;Text", false, false).as_deref(), Some("Test Text"));
}

#[test]
fn remove_control_characters_keeps_printables_and_joiners() {
    for text in ["plain text", "a\nb\tc\u{a0}d\u{2028}e", ""] {
        assert_eq!(remove_control_characters(text), text);
    }
    assert_eq!(remove_control_characters("a\nb\x07c\u{200b}d"), "a\nbcd");
    assert_eq!(remove_control_characters("\x00\x07"), "");
    // zero-width non-joiner and joiner are kept (Persian, Indic scripts, emoji)
    for text in ["نگاه\u{200c}ها", "क्\u{200d}ष", "\u{1f469}\u{200d}\u{1f4bb}"] {
        assert_eq!(remove_control_characters(text), text);
    }
    assert_eq!(remove_control_characters("a\u{200c}b\x07\u{200d}c"), "a\u{200c}b\u{200d}c");
    // end to end, see issue #1056
    let page = format!("<html><body><article><p>{}</p></article></body></html>", "نگاه\u{200c}ها ".repeat(30));
    for format in [Format::Txt, Format::Markdown, Format::Xml, Format::Json] {
        let result = common::extract(&page, |args| args.output_format = format).unwrap();
        assert!(result.contains("نگاه\u{200c}ها"), "{format:?}");
    }
    // drop paragraphs / lines made only of zero-width characters (TXT and XML)
    let page = format!(
        "<html><body><article><p>hello world this is a long enough paragraph for extraction to work properly yes</p><p>\u{200c}\u{200d}</p><p>{}</p></article></body></html>",
        "نگاه\u{200c}ها ".repeat(20)
    );
    let txt = common::extract(&page, |args| args.output_format = Format::Txt).unwrap();
    assert!(!txt.contains("\u{200c}\u{200d}"));
    assert!(txt.contains("نگاه\u{200c}ها"));
    let xml = common::extract(&page, |args| args.output_format = Format::Xml).unwrap();
    assert!(!xml.contains("<p>\u{200c}\u{200d}</p>"));
    assert!(xml.contains("نگاه\u{200c}ها"));
}

#[test]
fn line_processing_cases() {
    let cases: &[(&str, bool, bool, Option<&str>)] = &[
        ("  Test \t text\n", false, false, Some("Test text")),
        ("a\nb.\nc", false, false, Some("a b. c")),
        ("a&nbsp;b&#10;c&#13;d", false, false, Some("a b c d")),
        ("a\u{2028}b\u{a0}c\u{3000}d", false, false, Some("a b c d")),
        ("a\x07b\u{200b}c", false, false, Some("abc")),
        (" \t\n\u{a0}", false, false, None),
        ("&nbsp;", false, false, None),
        ("\x07", false, false, None),
        ("  keep \n  spacing\x07 ", true, false, Some("  keep \n  spacing ")),
        ("&nbsp;x&#10;", true, false, Some("\u{a0}x\n")),
        (" a  b\n", false, true, Some(" a b ")),
        ("a  b", false, true, Some("a b")),
        ("\ta b", false, true, Some(" a b")),
        (" ", false, true, None),
        // text made only of zero-width joiners is dropped (invisible lines)
        ("\u{200c}\u{200d}", false, false, None),
        ("\u{200c} \u{200d}", false, false, None),
        ("نگاه\u{200c}ها", false, false, Some("نگاه\u{200c}ها")),
        ("\u{200c}\u{200d}", true, false, None),
        ("  \u{200c}\u{200d}  ", true, false, None),
    ];
    for (line, preserve_space, trailing_space, expected) in cases {
        assert_eq!(line_processing(line, *preserve_space, *trailing_space).as_deref(), *expected, "{line:?}");
    }
}

#[test]
fn input_is_loaded_and_repaired() {
    let names = |bytes: &[u8]| detect_encoding(bytes).into_iter().map(encoding_name).collect::<Vec<_>>();
    assert_eq!(names("高山云雾出好茶".as_bytes()), ["utf-8"]);
    let (gb18030, _, _) = encoding_rs::GB18030.encode("高山云雾出好茶");
    assert!(names(&gb18030).contains(&"gb18030".to_owned()));
    assert!(names(&gb18030.repeat(1000)).contains(&"gb18030".to_owned()));

    assert!(is_dubious_html("This is a string."));
    let repaired = |html: &str| repair_faulty_html(html, &html.chars().take(50).collect::<String>().to_lowercase());
    assert_eq!(repaired("<!DOCTYPE html PUBLIC />\n<html></html>"), "\n<html></html>");
    assert_eq!(repaired("<html>\n</html>"), "<html>\n</html>");
    assert_eq!(repaired("<html/>\n</html>"), "<html>\n</html>");
    assert_eq!(
        repaired("<!DOCTYPE html>\n<html lang=\"en-US\"/>\n<head/>\n<body/>\n</html>"),
        "<!DOCTYPE html>\n<html lang=\"en-US\">\n<head/>\n<body/>\n</html>"
    );
    assert_eq!(
        repaired("<!DOCTYPE html><html><head></head><body>Foo <br/> Bar</body></html>"),
        "<!DOCTYPE html><html><head></head><body>Foo <br/> Bar</body></html>\n"
    );
    // XML-illegal chars are stripped pre-parse
    assert_eq!(
        repaired("<html><body><p>a\x00b\x1dc\u{fffe}\u{ffff}d</p>\t<p>keep\tme</p></body></html>"),
        "<html><body><p>abcd</p>\t<p>keep\tme</p></body></html>"
    );
    let page = format!(
        "<html><body><article>{}</article></body></html>",
        "<p>Long enough article paragraph\x1d for baseline\u{ffff} to trigger.</p>".repeat(3)
    );
    assert!(trafilatura::baseline(&page).3 > 0);
    assert!(common::extract(&page, |args| args.fast = true).is_some());

    let mut dom = Dom::new();
    assert!(load_html(&mut dom, "<html><body>ÄÖÜ</body></html>").is_some());
    assert!(
        load_html(&mut dom, "<?xml version=\"1.0\" encoding=\"utf-8\"?><html><body><p>ABC</p></body></html>").is_some()
    );
    for bytes in [&b"<html><body>\x2f\x2e\x9f</body></html>"[..], &b"<html><body>\x2f\x2e\x9f</body></html>"[..]] {
        let text = trafilatura::decoding::decode_file(bytes, None);
        assert!(load_html(&mut dom, &text).is_some());
    }
    // no input
    assert!(trafilatura::extract(b"", &Options::default(), &[], Some("0000")).is_none());
    // GZip
    let compressed = std::fs::read(format!("{RESOURCES_DIR}/webpage.html.gz")).unwrap();
    assert!(common::extract_bytes(&compressed, |_| {}).unwrap().contains("Long story short,"));

    // unicode normalization
    assert_ne!(normalize_unicode("A\u{308}ffin"), "A\u{308}ffin");
    let result =
        common::extract("<html><body><p>A\u{308}ffin</p></body></html>", |args| args.config = Some(zero_config()));
    assert_eq!(result.as_deref(), Some("Äffin"));

    // output format
    let xml = common::extract("<html><body><p>ABC</p></body></html>", |args| args.output_format = Format::Xml).unwrap();
    assert!(xml.contains("ABC"));
    assert!(Format::parse("xyz").is_none());
    let document = common::bare("<html><body><p>ABC</p></body></html>", |_| {}).unwrap();
    assert_eq!(document.text.as_deref(), Some("ABC"));

    // text elements
    let options = options();
    let mut dom = Dom::new();
    let elem = dom.element("p");
    dom.set_text(elem, Some("text".to_owned()));
    let handled = handle_textelem(&mut dom, elem, &Default::default(), &options).unwrap();
    assert_eq!(dom.text(handled), Some("text"));
    let elem = dom.element("unexpected");
    dom.set_text(elem, Some("text".to_owned()));
    assert!(handle_textelem(&mut dom, elem, &Default::default(), &options).is_none());
}

const HEADBITS: &str = r#"<meta charset="utf-8"><title>Some title</title>"#;
const PARA: &str = "<p>Alpha body paragraph with enough plain text to matter here.</p>";
/// The HTML5 sectioning elements libxml2 fails to close the implied head on.
const SEMANTIC_TAGS: &[&str] = &["main", "header", "footer", "nav", "article", "section", "aside", "figure"];

/// A document without explicit `<head>` and `<body>` tags.
fn implied_head_doc(inner: &str) -> String {
    format!("<!DOCTYPE html><html>{HEADBITS}{inner}")
}

fn child_tags(dom: &Dom, node: Node) -> Vec<String> {
    dom.children(node).iter().map(|child| dom.tag(*child).to_owned()).collect()
}

fn find(dom: &Dom, node: Node, tag: &str) -> Option<Node> {
    dom.descendants(node).into_iter().find(|elem| dom.is(*elem, tag))
}

fn child(dom: &Dom, node: Node, tag: &str) -> Option<Node> {
    dom.children(node).iter().copied().find(|elem| dom.is(*elem, tag))
}

#[test]
fn semantic_element_relocated_to_body() {
    for tag in SEMANTIC_TAGS {
        let mut dom = Dom::new();
        let tree = load_html(&mut dom, &implied_head_doc(&format!("<{tag}>{PARA}</{tag}>"))).unwrap();
        let element = find(&dom, tree, tag).unwrap();
        assert_eq!(dom.tag(dom.parent(element).unwrap()), "body", "{tag}");
        // head keeps exactly its head content
        assert_eq!(child_tags(&dom, child(&dom, tree, "head").unwrap()), ["meta", "title"]);
    }
}

#[test]
fn relocated_content_survives_cleaning() {
    for tag in ["main", "header", "article", "section"] {
        let mut dom = Dom::new();
        let tree = load_html(&mut dom, &implied_head_doc(&format!("<{tag}>{PARA}</{tag}>"))).unwrap();
        let copy = dom.deep_copy(tree);
        let cleaned = trafilatura::htmlprocessing::tree_cleaning(&mut dom, copy, &options());
        assert!(dom.text_content(cleaned).contains("Alpha body paragraph"), "{tag}");
    }
}

#[test]
fn head_content_not_relocated() {
    let doc = implied_head_doc(&format!(
        r#"<style>p{{color:red}}</style><link rel="icon" href="data:,"><main>{PARA}</main><script>var x = 1;</script>"#
    ));
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, &doc).unwrap();
    let head = child(&dom, tree, "head").unwrap();
    assert_eq!(child_tags(&dom, head), ["meta", "title", "style", "link", "script"]);
    assert_eq!(dom.text(child(&dom, head, "title").unwrap()), Some("Some title"));
    assert_eq!(child_tags(&dom, child(&dom, tree, "body").unwrap()), ["main"]);
}

#[test]
fn explicit_head_document_unchanged() {
    let explicit = format!("<!DOCTYPE html><html><head>{HEADBITS}</head><body><main>{PARA}</main></body></html>");
    for doc in [explicit, implied_head_doc(&format!("<main>{PARA}</main>"))] {
        let mut dom = Dom::new();
        let tree = load_html(&mut dom, &doc).unwrap();
        let main = find(&dom, tree, "main").unwrap();
        assert_eq!(dom.tag(dom.parent(main).unwrap()), "body");
        assert_eq!(child_tags(&dom, child(&dom, tree, "head").unwrap()), ["meta", "title"]);
        let copy = dom.deep_copy(tree);
        let cleaned = trafilatura::htmlprocessing::tree_cleaning(&mut dom, copy, &options());
        assert!(dom.text_content(cleaned).contains("Alpha body paragraph"));
    }
}

#[test]
fn explicit_head_with_misnested_content_repaired() {
    let doc = format!(
        "<!DOCTYPE html><html><head><title>T</title><main>{PARA}</main></head><body><p>Trailing body paragraph.</p></body></html>"
    );
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, &doc).unwrap();
    assert_eq!(child_tags(&dom, child(&dom, tree, "body").unwrap()), ["main", "p"]);
}

#[test]
fn relocated_siblings_keep_order() {
    let doc = implied_head_doc(&format!("<header>Site header</header><main>{PARA}</main><p>Trailing para.</p>"));
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, &doc).unwrap();
    assert_eq!(child_tags(&dom, child(&dom, tree, "body").unwrap()), ["header", "main", "p"]);
}

#[test]
fn text_after_relocated_elements_keeps_its_place() {
    let mut dom = Dom::new();
    let tree =
        load_html(&mut dom, &implied_head_doc(&format!("<header>Site header</header>Middle text<main>{PARA}</main>")))
            .unwrap();
    let text = dom.text_content(child(&dom, tree, "body").unwrap());
    let at = |needle: &str| text.find(needle).unwrap();
    assert!(at("Site header") < at("Middle text") && at("Middle text") < at("Alpha body"));
    let tree = load_html(&mut dom, &implied_head_doc(&format!("<main>{PARA}</main>Trailing text"))).unwrap();
    let text = dom.text_content(child(&dom, tree, "body").unwrap());
    assert!(text.find("Alpha body").unwrap() < text.find("Trailing text").unwrap());
}

#[test]
fn extract_recovers_implied_head_article() {
    let doc = implied_head_doc(
        "<main><article><h1>On implied heads</h1><p>Documents that omit the head and body tags are valid HTML5, and hand-written sites in that style are common enough that an extractor cannot treat the shape as an error.</p><div class=\"footnotes\"><ol><li id=\"fn1\"><p>The footnote that qualifies the claim above and must survive extraction.</p></li></ol></div></article></main>",
    );
    let out =
        common::extract(&doc, |args| args.url = Some("https://example.org/implied".to_owned())).unwrap_or_default();
    assert!(out.contains("extractor cannot treat the shape as an error"), "{out}");
    assert!(out.contains("qualifies the claim above"), "{out}");
}

#[test]
fn extract_recovers_implied_head_article_before_a_list() {
    let items: String = (0..3)
        .map(|number| format!("<li><p>Reader comment {number}: I tried this on my own site and saw the same behaviour, which surprised me because the page renders fine in every browser.</p></li>"))
        .collect();
    let doc = implied_head_doc(&format!(
        "<main><article><h1>On implied heads</h1><p>Documents that omit the head and body tags are valid HTML5, and hand-written sites in that style are common enough that an extractor cannot treat the shape as an error.</p><p>The second paragraph carries the argument further with more plain prose about parsing, so that the article is clearly the main content of the page.</p><p>A third paragraph closes the article with a remark about libxml2 and its implied head.</p></article></main><ul>{items}</ul>"
    ));
    for config in ["", "fast", "recall"] {
        let out = common::extract(&doc, |args| {
            args.url = Some("https://example.org/implied".to_owned());
            args.fast = config == "fast";
            args.favor_recall = config == "recall";
        })
        .unwrap_or_default();
        assert!(out.contains("extractor cannot treat the shape as an error"), "{config}: {out}");
    }
}

#[test]
fn documents_are_isolated() {
    // a document has no body until an extraction gives it one
    let (first, second) = (Document::default(), Document::default());
    assert!(first.body.is_none() && second.body.is_none());
}

#[test]
fn parsed_trees_hold_no_comments() {
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, "<html><body><!-- comment --><p id='x'>Text</p></body></html>").unwrap();
    assert_eq!(dom.to_xml(tree).matches("comment").count(), 0);
}

/// Whether a language classifier is there (the fork's `LANGID_FLAG`, py3langid).
const LANGID: bool = trafilatura::utils::LANGID;

fn today() -> String {
    trafilatura::utils::today()
}

fn xml_body(dom: &mut Dom, text: &str) -> Node {
    xmlread::fromstring(dom, text, false).unwrap()
}

#[test]
fn xml_to_csv_rows() {
    let mut dom = Dom::new();
    let mut doc = Document {
        body: Some(xml_body(&mut dom, "<xml/>")),
        commentsbody: Some(xml_body(&mut dom, "<xml/>")),
        ..Document::default()
    };
    assert_eq!(
        trafilatura::xmlout::xml_to_csv(&mut dom, &doc, false),
        "null\tnull\tnull\tnull\tnull\tnull\tnull\tnull\tnull\tnull\tnull\tnull\tnull\tnull\tnull\tnull\tnull\tnull\r\n"
    );
    doc.title = Some("Test title".to_owned());
    doc.url = Some("https://example.org".to_owned());
    doc.hostname = Some("example.org".to_owned());
    doc.id = Some("1".to_owned());
    doc.license = Some("CC BY-SA".to_owned());
    doc.image = Some("https://example.org/image.jpg".to_owned());
    doc.pagetype = Some("article".to_owned());
    doc.body = Some(xml_body(&mut dom, "<p>Test text</p>"));
    doc.commentsbody = Some(xml_body(&mut dom, "<p>Test comment</p>"));
    assert_eq!(
        trafilatura::xmlout::xml_to_csv(&mut dom, &doc, false),
        "https://example.org\t1\tnull\texample.org\tTest title\thttps://example.org/image.jpg\tnull\tTest text\tTest comment\tCC BY-SA\tarticle\tnull\tnull\tnull\tnull\tnull\tnull\tnull\r\n"
    );
    let page = "<html><body><p>ÄÄÄÄÄÄÄÄÄÄÄÄÄÄ</p></body></html>";
    assert!(
        common::extract(page, |args| {
            args.output_format = Format::Csv;
            args.config = Some(zero_config());
        })
        .is_some()
    );
    let csv = common::extract(page, |args| {
        args.output_format = Format::Csv;
        args.include_comments = false;
        args.config = Some(zero_config());
    })
    .unwrap();
    assert_eq!(csv.split('\t').nth(8), Some("null"));
}

#[test]
fn metadata_fields_same_across_formats() {
    // appended CSV columns carry the metadata values, lists joined with ';'
    let mut dom = Dom::new();
    let doc = Document {
        body: Some(xml_body(&mut dom, "<p>Test text</p>")),
        commentsbody: Some(xml_body(&mut dom, "<xml/>")),
        author: Some("Jane Doe".to_owned()),
        description: Some("A description".to_owned()),
        sitename: Some("Example".to_owned()),
        categories: vec!["news".to_owned(), "tech".to_owned()],
        tags: vec!["a".to_owned(), "b".to_owned()],
        language: Some("en".to_owned()),
        filedate: Some("2026-11-11".to_owned()),
        ..Document::default()
    };
    let row = trafilatura::xmlout::xml_to_csv(&mut dom, &doc, false);
    let fields: Vec<&str> = row.trim_end_matches(['\r', '\n']).split('\t').collect();
    assert_eq!(fields[11..], ["Jane Doe", "A description", "Example", "news;tech", "a;b", "en", "2026-11-11"]);

    let html = format!(
        "<html><head><meta property=\"og:image\" content=\"https://example.org/a.jpg\"><meta property=\"og:type\" content=\"article\"></head><body><article><p>{}</p></article></body></html>",
        "This is a perfectly ordinary English sentence about the weather today. ".repeat(20)
    );
    let today = today();
    let result = |format: Format| {
        common::extract(&html, |args| {
            args.output_format = format;
            args.with_metadata = true;
        })
        .unwrap()
    };
    for format in [Format::Markdown, Format::Txt] {
        let text = result(format);
        assert!(text.contains("image: https://example.org/a.jpg"), "{text}");
        assert!(text.contains("pagetype: article"), "{text}");
        assert!(text.contains(&format!("filedate: \"{today}\"")), "{text}");
        if LANGID {
            assert!(text.contains("language: en"));
        }
    }
    let xml = result(Format::Xml);
    assert!(xml.contains("image=\"https://example.org/a.jpg\""));
    assert!(xml.contains("pagetype=\"article\""));
    assert!(xml.contains(&format!("filedate=\"{today}\"")));
    if LANGID {
        assert!(xml.contains("language=\"en\""));
    }
    let html_output = result(Format::Html);
    assert!(html_output.contains("<meta name=\"image\" content=\"https://example.org/a.jpg\"/>"), "{html_output}");
    assert!(html_output.contains("<meta name=\"pagetype\" content=\"article\"/>"));
    assert!(html_output.contains(&format!("<meta name=\"filedate\" content=\"{today}\"/>")));
    if LANGID {
        assert!(html_output.contains("<meta name=\"language\" content=\"en\"/>"));
    }
    let tei = result(Format::XmlTei);
    assert!(tei.contains("<note type=\"image\">https://example.org/a.jpg</note>"));
    assert!(tei.contains("<note type=\"pagetype\">article</note>"));
    if LANGID {
        assert!(tei.contains("<language ident=\"en\">en</language>"));
    }
    // the extra metadata columns are appended at the end, in the same order
    let csv = result(Format::Csv);
    let fields: Vec<&str> = csv.trim_end_matches(['\r', '\n']).split('\t').collect();
    assert_eq!(fields.len(), 18);
    assert_eq!(fields[5], "https://example.org/a.jpg");
    assert_eq!(fields[10], "article");
    assert_eq!(fields[16], if LANGID { "en" } else { "null" });
    assert_eq!(fields[17], today);
    let json: serde_json::Value = serde_json::from_str(&result(Format::Json)).unwrap();
    assert!(json.get("raw_text").is_none());
    assert_eq!(json["image"], "https://example.org/a.jpg");
    assert_eq!(json["pagetype"], "article");
    assert_eq!(json["filedate"], today.as_str());
    if LANGID {
        assert_eq!(json["language"], "en");
    }
}

#[test]
fn json_output() {
    let page = "<html><body><p>ÄÄÄÄÄÄÄÄÄÄÄÄÄÄ</p></body></html>";
    let json = |with_metadata: bool, comments: bool| {
        common::extract(page, |args| {
            args.output_format = Format::Json;
            args.config = Some(zero_config());
            args.with_metadata = with_metadata;
            args.include_comments = comments;
        })
        .unwrap()
    };
    let result = json(false, true);
    assert!(result.contains('Ä') && result.ends_with('}'));
    let result = json(true, true);
    assert!(result.ends_with('}'));
    assert!(result.contains("\"fingerprint\":"));
    assert!(result.contains("\"language\":"));
    assert!(json(false, false).ends_with('}'));
}

#[test]
fn python_output() {
    // bare_extraction's document; `as_dict()` and its 21 keys are Python's own (the fields are
    // the same in `Document`)
    let document = common::bare("<html><body><p>ÄÄÄÄÄÄÄÄÄÄÄÄÄÄ</p></body></html>", |options| {
        *options = Options { format: Format::Python, ..Options::with_config(zero_config()) };
    })
    .unwrap();
    assert_eq!(document.text.as_deref(), Some("ÄÄÄÄÄÄÄÄÄÄÄÄÄÄ"));
}

#[test]
fn exotic_tags() {
    let options = Options::with_config(zero_config());
    // cover some edge cases with a specially crafted file
    let result = common::extract(&resource("exotic_tags.html"), |args| {
        args.url = Some("http://exotic_tags".to_owned());
        args.record_id = Some("0000".to_owned());
        args.output_format = Format::XmlTei;
    })
    .unwrap();
    assert!(result.contains("Teletype text"));
    assert!(result.contains("My new car is silver."));
    let mut dom = Dom::new();
    let content = xmlread::fromstring(&mut dom, &resource("exotic_tags_tei.html"), false).unwrap();
    let checked = trafilatura::xmlout::check_tei(&mut dom, content, Some("http://dummy"));
    let written = dom.to_xml(checked);
    assert!(
        written.starts_with("<html>\n<text>\n<body>\n<div>\n\n<hi rend=\"uppercase\">Hello</hi>\n<p>Teletype text</p>"),
        "{written}"
    );
    // misformed HTML declaration
    let page = r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN" 2012"http://www.w3.org/TR/html4/loose.dtd"><html><head></head><body><p>ABC</p></body></html>"#;
    assert!(common::extract(page, |args| args.config = Some(zero_config())).unwrap().contains("ABC"));
    // quotes and tables without content
    let quote = dom.element("quote");
    assert!(trafilatura::main_extractor::handle_quotes(&mut dom, quote, &options).is_none());
    let table = dom.element("table");
    let catalog = trafilatura::settings::TAG_CATALOG.iter().map(|tag| (*tag).to_owned()).collect();
    assert!(trafilatura::main_extractor::handle_table(&mut dom, table, &catalog, &options).is_none());
    // p within p, the last <lb> deleted
    let element = dom.element("p");
    dom.set_text(element, Some("1st part.".to_owned()));
    let second = dom.sub_element(element, "p");
    dom.set_text(second, Some("2nd part.".to_owned()));
    dom.sub_element(element, "lb");
    let potential = ["p".to_owned()].into_iter().collect();
    let converted = trafilatura::main_extractor::handle_paragraphs(&mut dom, element, &potential, &options).unwrap();
    assert_eq!(dom.to_xml(converted), "<p>1st part. 2nd part.</p>");
    // naked div with <lb>
    let result = common::extract("<html><body><main><div>1.<br/>2.<br/>3.<br/></div></main></body></html>", |args| {
        args.fast = true;
        args.config = Some(zero_config());
    })
    .unwrap();
    assert!(result.contains("1.\n2.\n3."), "{result}");
    // HTML5: <details>
    let page = "<html><body><article><details><summary>Epcot Center</summary><p>Epcot is a theme park at Walt Disney World Resort featuring exciting attractions, international pavilions, award-winning fireworks and seasonal special events.</p></details></article></body></html>";
    for fast in [true, false] {
        let result = common::extract(page, |args| {
            args.fast = fast;
            args.config = Some(zero_config());
        })
        .unwrap();
        assert!(result.contains("Epcot Center") && result.contains("award-winning fireworks"), "{result}");
    }
    // edge cases
    let page = r#"<!DOCTYPE html>
<html>
  <head>
    <meta charset="UTF-8">
    <title>A weird bug</title>
  </head>
  <body>
      <div>
        <h1>Lorem ipsum dolor sit amet, consectetur adipiscing elit.</h1>
        <h2>Sed et interdum lectus.</h2>
        <p>Quisque molestie nunc eu arcu condimentum fringilla.</p>
        <!-- strong can be changed to b, em, i, u, or kbd -->
        <strong><a></a></strong>
        <h2>Aliquam eget interdum elit, id posuere ipsum.</h2>
        <p>Phasellus lectus erat, hendrerit sed tortor ac, dignissim vehicula metus.<br/></p>
      </div>
  </body>
</html>"#;
    let all = |args: &mut Args| {
        args.include_formatting = Some(true);
        args.include_links = true;
        args.include_images = true;
    };
    assert!(common::extract(page, all).is_some());
    let page = r#"<!DOCTYPE html>
<html>
  <head>
    <meta charset="UTF-8">
    <title>A weird bug</title>
  </head>
  <body>
    <div id="content">
      <h1>A header</h1>
      <h2>Very specific bug so odd</h2>
      <h3>Nested header</h3>
      <p>Some "hyphenated-word quote" followed by a bit more text line.</p>
      <em><p>em improperly wrapping p here</p></em>
      <p>Text here<br/></p>
      <h3>More articles</h3>
    </div>
  </body>
</html>"#;
    for focus in ["", "precision", "recall"] {
        let result = common::extract(page, |args| {
            all(args);
            args.favor_precision = focus == "precision";
            args.favor_recall = focus == "recall";
        })
        .unwrap();
        assert!(result.contains("em improperly wrapping p here"), "{focus}: {result}");
        assert!(result.ends_with("Text here"), "{focus}: {result}");
    }
    // comments
    let result = common::extract(
        "<html><body><article><p>text</p><div class=\"comments\"><p>comment</p></div></article></body></html>",
        |args| {
            args.include_comments = true;
            args.fast = true;
            args.config = Some(zero_config());
        },
    )
    .unwrap();
    assert!(result.ends_with("\ncomment"), "{result}");
}

/// `extract(page, config=ZERO_CONFIG, **kwargs)`.
fn zero(page: &str, set: impl FnOnce(&mut Args)) -> Option<String> {
    common::extract(page, |args| {
        args.config = Some(zero_config());
        set(args);
    })
}

fn xml_format(args: &mut Args) {
    args.output_format = Format::Xml;
}

#[test]
fn formatting() {
    // trailing <lb>
    let result = zero("<html><body><p>This here is the text.<br/></p></body></html>", xml_format).unwrap();
    assert!(!result.contains("lb"));
    // simple formatting
    let result = zero("<html><body><p><b>This here is in bold font.</b></p></body></html>", |args| {
        xml_format(args);
        args.include_formatting = Some(true);
    })
    .unwrap();
    assert!(result.contains("<hi rend=\"#b\">This here is in bold font.</hi>"));
    // titles as markdown
    let page = "<html><body><article><h3>Title</h3><p><b>This here is in bold font.</b>Non-bold here</p></article></body></html>";
    let result = zero(page, |args| {
        args.output_format = Format::Txt;
        args.include_formatting = Some(true);
    })
    .unwrap();
    assert_eq!(result, "### Title\n\n**This here is in bold font.**Non-bold here");
    assert_eq!(zero(page, |args| args.output_format = Format::Markdown).unwrap(), result);
    let options = Options { format: Format::Markdown, formatting: true, ..Options::with_config(zero_config()) };
    let (dom, document) = trafilatura::bare_extraction(page, &options, &[]).unwrap();
    assert!(dom.to_xml(document.body.unwrap()).contains("<hi rend=\"#b\">"));

    let meta_page = "<html><head><title>Test</title></head><body><p>ABC.</p></body></html>";
    let result = zero(meta_page, |args| {
        args.output_format = Format::Markdown;
        args.with_metadata = true;
    })
    .unwrap();
    assert!(result.starts_with("---\ntitle: Test\nfingerprint: "), "{result}");
    assert!(result.ends_with("---\nABC."), "{result}");
    // the record ID and fingerprint are in the header, as in the other formats
    let json: serde_json::Value = serde_json::from_str(
        &zero(meta_page, |args| {
            args.output_format = Format::Json;
            args.with_metadata = true;
            args.record_id = Some("doc-1".to_owned());
        })
        .unwrap(),
    )
    .unwrap();
    for format in [Format::Markdown, Format::Txt] {
        let result = zero(meta_page, |args| {
            args.output_format = format;
            args.with_metadata = true;
            args.record_id = Some("doc-1".to_owned());
        })
        .unwrap();
        assert!(
            result.contains(&format!("\nfingerprint: {}\nid: doc-1\n", json["fingerprint"].as_str().unwrap())),
            "{result}"
        );
    }

    let formatted_txt = |page: &str| {
        zero(page, |args| {
            args.output_format = Format::Txt;
            args.include_formatting = Some(true);
        })
        .unwrap()
    };
    // space between paragraphs
    let result = formatted_txt(
        "<html><body><article><h3>Title</h3><p>Paragraph 1</p><p>Paragraph 2</p></article></body></html>",
    );
    assert!(result.ends_with("Paragraph 1\n\nParagraph 2"));
    // code sections
    let result = formatted_txt(
        "<html><body><article><h3>Title</h3><p>Here is a code sample:</p><code>import trafilatura</code></p></article></body></html>",
    );
    assert_eq!(result, "### Title\n\nHere is a code sample:\n\n`import trafilatura`");
    let result = formatted_txt(
        r#"<html><body><article><h3>Title</h3><p>Here is a code sample:</p><code><span>import</span> <span>something</span><br/>something.run("somewhere")</code><p>Sometimes code is wrapped using <code>pre</code> and <code>code</code>:</p><pre><code>import trafilatura
trafilatura.extract("")</code></pre><p>Less often code is wrapped using just <code>pre</code>:</p><pre>
trafilatura.extract("")</pre></article></body></html>"#,
    );
    assert_eq!(
        result,
        "### Title\n\nHere is a code sample:\n\n```\nimport something\nsomething.run(\"somewhere\")\n```\nSometimes code is wrapped using `pre` and `code`:\n\n```\nimport trafilatura\ntrafilatura.extract(\"\")\n```\nLess often code is wrapped using just `pre`:\n\n```\ntrafilatura.extract(\"\")\n```"
    );
    let formatted_xml = |page: &str| {
        zero(page, |args| {
            xml_format(args);
            args.include_formatting = Some(true);
        })
        .unwrap()
    };
    // nested
    let result = formatted_xml("<html><body><p><b>This here is in bold and <i>italic</i> font.</b></p></body></html>");
    assert!(result.contains("<hi rend=\"#b\">This here is in bold and <hi rend=\"#i\">italic</hi> font.</hi>"));
    // empty
    assert!(formatted_xml("<html><body><p><b><i></i></b></p></body></html>").contains("<main/>"));
    // wild div
    let result = formatted_xml("<html><body><article><div><strong>Wild text</strong></div></article></body></html>");
    assert!(result.contains("<p>") && result.contains("<hi rend=\"#b\">Wild text</hi>"), "{result}");
    assert_eq!(
        zero("<html><body><article><div><strong>Wild text</strong></div></article></body></html>", |_| {}).as_deref(),
        Some("Wild text")
    );
    // links
    assert_eq!(
        zero("<html><body><p><a href=\"\">Link text</a></p></body></html>", |_| {}).as_deref(),
        Some("Link text")
    );
    // line-breaks
    assert_eq!(zero("<html><body><p><br/></p></body></html>", |_| {}).as_deref(), Some(""));
    assert_eq!(
        zero("<html><body><p><br/>Here is the text.</p></body></html>", |_| {}).as_deref(),
        Some("Here is the text.")
    );
    // formatting tails
    let mut dom = Dom::new();
    let element = dom.element("hi");
    dom.set_text(element, Some("Here is the text.".to_owned()));
    dom.set_tail(element, Some("And a tail.".to_owned()));
    let converted = trafilatura::main_extractor::handle_formatting(&mut dom, element, &Options::default()).unwrap();
    assert_eq!(dom.to_xml(converted), "<p><hi>Here is the text.</hi>And a tail.</p>");
    // no wrapper inside a protected parent
    let item = dom.element("item");
    let element = dom.sub_element(item, "hi");
    dom.set_text(element, Some("Here is the text.".to_owned()));
    let converted = trafilatura::main_extractor::handle_formatting(&mut dom, element, &Options::default()).unwrap();
    assert_eq!(dom.to_xml(converted), "<hi>Here is the text.</hi>");
    // empty elements
    let result = zero("<html><body><div>\t\n</div><div>There is text here.</div></body></html>", xml_format).unwrap();
    assert!(result.contains("<main>\n    <p>There is text here.</p>\n  </main>"), "{result}");
    // lists with links
    let result = zero(
        r#"<html><body><article><ul><li>Number 1</li><li>Number <a href="test.html">2</a></li><li>Number 3</li><p>Test</p></article></body></html>"#,
        |args| {
            xml_format(args);
            args.include_links = true;
        },
    )
    .unwrap();
    assert!(result.contains("<item>Number <ref target=\"test.html\">2</ref></item>"), "{result}");
    let result = zero(
        r#"<html><body><article>
        <ul>
            <li>Number 0</li>
            <li>Number <a href="test.html">1</a></li>
            <li><a href="test.html">Number 2</a> n2</li>
            <li>Number 3</li>
            <li><p>Number 4</p> n4</li>
        </ul>
        Test</article></body></html>
    "#,
        |args| {
            args.output_format = Format::Markdown;
            args.include_links = true;
        },
    )
    .unwrap();
    assert_eq!(
        result,
        "- Number 0\n- Number [1](test.html)\n- [Number 2](test.html) n2\n- Number 3\n- Number 4 n4\n\nTest"
    );
    // XML and Markdown formatting within <p>
    let page = r#"<html><body><p><b>bold</b>, <i>italics</i>, <tt>tt</tt>, <strike>deleted</strike>, <u>underlined</u>, <a href="test.html">link</a> and additional text to bypass detection.</p></body></html>"#;
    let plain = "bold, italics, tt, deleted, underlined, link and additional text to bypass detection.";
    let marked =
        "**bold**, *italics*, `tt`, ~~deleted~~, <u>underlined</u>, link and additional text to bypass detection.";
    let linked = marked.replace(" link ", " [link](test.html) ");
    for (formatting, txt, links, expected) in [
        (false, false, false, plain),
        (true, false, false, marked),
        (true, true, false, marked),
        (true, false, true, linked.as_str()),
    ] {
        let result = zero(page, |args| {
            args.fast = true;
            args.include_formatting = Some(formatting);
            args.include_links = links;
            if txt {
                args.output_format = Format::Txt;
            }
        })
        .unwrap();
        assert_eq!(result, expected);
    }
    for (links, link) in [(false, "link"), (true, "<ref target=\"test.html\">link</ref>")] {
        let result = zero(page, |args| {
            xml_format(args);
            args.fast = true;
            args.include_formatting = Some(true);
            args.include_links = links;
        })
        .unwrap();
        let expected = format!(
            "<p><hi rend=\"#b\">bold</hi>, <hi rend=\"#i\">italics</hi>, <hi rend=\"#t\">tt</hi>, <del rend=\"overstrike\">deleted</del>, <hi rend=\"#u\">underlined</hi>, {link} and additional text to bypass detection.</p>"
        );
        assert!(result.contains(&expected), "{result}");
    }
    // double <p>-elems
    let result = zero("<html><body><p>AAA, <p>BBB</p>, CCC.</p></body></html>", |args| {
        xml_format(args);
        args.include_formatting = Some(true);
        args.include_links = true;
        args.fast = true;
    })
    .unwrap();
    assert!(result.contains("AAA") && result.contains("BBB") && result.contains("CCC"));
    // line-break following formatting
    let result = zero(
        "<html><body><article><p><strong>Staff Review of the Financial Situation</strong><br>Domestic financial conditions remained accommodative over the intermeeting period.</p></article></body></html>",
        |args| {
            args.output_format = Format::Txt;
            args.fast = true;
        },
    )
    .unwrap();
    assert_eq!(
        result,
        "Staff Review of the Financial Situation\nDomestic financial conditions remained accommodative over the intermeeting period."
    );
    // title with formatting
    let result = zero(
        r#"<html><body><article><h4 id="1theinoperator">1) The <code>in</code> Operator</h4><p>The easiest way to check if a Python string contains a substring is to use the <code>in</code> operator. The <code>in</code> operator is used to check data structures for membership in Python. It returns a Boolean (either <code>True</code> or <code>False</code>) and can be used as follows:</p></article></body></html>"#,
        |args| {
            xml_format(args);
            args.fast = true;
            args.include_formatting = Some(true);
        },
    )
    .unwrap();
    assert!(result.contains("<head rend=\"h4\">1) The <code>in</code> Operator</head>"), "{result}");
    assert!(result.contains("<p>The easiest way to check if a Python string contains a substring is to use the <code>in</code> operator. The <code>in</code> operator is used to check data structures for membership in Python. It returns a Boolean (either <code>True</code> or <code>False</code>) and can be used as follows:</p>"));
    let page = "
    <html><head><body><article>python code below:
<pre><code>
def test:
    print('hello')
    print('world')
    </code></pre>
    </article></body></html>
    ";
    let result = zero(page, |args| {
        args.output_format = Format::Markdown;
        args.include_formatting = Some(true);
    })
    .unwrap();
    assert_eq!(result, "python code below:\n```\ndef test:\n    print('hello')\n    print('world')\n    \n```");
    let result =
        zero("<html><body><table><td><p>Sjätte <nobr>AP-fonden</nobr></p></td></table></body></html>", |args| {
            xml_format(args);
            args.include_tables = true;
        })
        .unwrap();
    assert!(result.contains("AP-fonden"));
}

fn catalog() -> std::collections::HashSet<String> {
    trafilatura::settings::TAG_CATALOG.iter().map(|tag| (*tag).to_owned()).collect()
}

#[test]
fn subelement_text_kept() {
    let md = |body: &str| md_inline(body, |_| {});
    // a container's tail follows its children
    assert!(md("<ul><li><div>A <b>B</b> C</div> tail</li></ul>").contains("**B** C tail"));
    // unexpected tags in a paragraph keep their text and tail
    assert!(md("<p>Hello <foo>bar</foo> world</p>").contains("Hello bar world"));
    // every line break in a flattened hi keeps its space
    assert!(md("<p>A <b>b<br>c<br>d</b> e</p>").contains("A **b c d** e"));
    assert!(md("<blockquote><p>Hello <foo>bar</foo> world</p></blockquote>").contains("bar world"));
    // a list in a cell keeps its tail, dropped or not
    for recall in [false, true] {
        let table = "<table><tr><td>a<ul><li>x</li></ul>after</td><td>b</td></tr></table>";
        assert!(table_md(table, |args| args.favor_recall = recall).unwrap().contains("after"));
    }
    // a whitespace-only item is dropped, numbering stays continuous
    assert!(md("<ol><li>a</li><li> <b> </b> </li><li>b</li></ol><p>after</p>").contains("1. a\n2. b"));
}

#[test]
fn subelement_tails_unit() {
    let options = options();
    let mut dom = Dom::new();
    let list = xml_body(&mut dom, "<list><item><div>A <hi>B</hi></div>\n\t </item></list>");
    let item = trafilatura::main_extractor::handle_lists(&mut dom, list, &options).unwrap();
    assert_eq!(dom.tail(find(&dom, item, "hi").unwrap()), None);
    let paragraph = xml_body(&mut dom, "<p>a <done>old</done> b</p>");
    let handled = trafilatura::main_extractor::handle_paragraphs(&mut dom, paragraph, &catalog(), &options).unwrap();
    assert!(!dom.itertext(handled).concat().contains("old"));
    // a teaser heading whose lead was consumed earlier is not emitted again (lanacion)
    let head = xml_body(&mut dom, "<head><done>Lead. </done>Teaser</head>");
    assert!(trafilatura::main_extractor::handle_titles(&mut dom, head, &options).is_none());
}

#[test]
fn markdown_metadata_yaml_safe() {
    use trafilatura::core::yaml_scalar;
    assert_eq!(yaml_scalar("Indu K Murthy"), "Indu K Murthy");
    assert_eq!(yaml_scalar("https://example.com/a:b"), "https://example.com/a:b");
    assert_eq!(yaml_scalar("élan vital"), "élan vital");
    assert_eq!(yaml_scalar("COP30: a guide"), "\"COP30: a guide\"");
    assert_eq!(yaml_scalar("#1 ranking"), "\"#1 ranking\"");
    assert_eq!(yaml_scalar("&launch"), "\"&launch\"");
    assert_eq!(yaml_scalar("true"), "\"true\"");
    assert_eq!(yaml_scalar("2024"), "\"2024\"");
    assert_eq!(yaml_scalar("[draft]"), "\"[draft]\"");
    assert_eq!(yaml_scalar("say \"hi\": now"), "\"say \\\"hi\\\": now\"");
    // the rendered scalars must round-trip exactly through a real YAML parser
    let load = |text: &str| yaml_rust2::YamlLoader::load_from_str(text).unwrap().remove(0);
    for value in [
        "COP30: a beginner’s guide",
        "#1 ranking",
        "&launch",
        "true",
        "[draft] note",
        "a \"quoted\" word",
        "Indu K Murthy",
    ] {
        let loaded = load(&format!("title: {}", yaml_scalar(value)));
        assert_eq!(loaded["title"].as_str(), Some(value), "{value}");
    }
    // end-to-end: a title with ": " is quoted
    let page = "<html><head><title>COP30: a beginner’s guide</title><meta name=\"author\" content=\"Indu K Murthy\"/></head><body><article><p>Some body text with enough words to be extracted.</p></article></body></html>";
    let result = zero(page, |args| {
        args.output_format = Format::Markdown;
        args.with_metadata = true;
    })
    .unwrap();
    let header = result.split("---\n").nth(1).unwrap();
    let meta = load(header);
    assert_eq!(meta["title"].as_str(), Some("COP30: a beginner’s guide"));
    assert_eq!(meta["author"].as_str(), Some("Indu K Murthy"));
    assert!(result.contains("title: \"COP30: a beginner’s guide\""));
}

#[test]
fn markdown_metadata_yaml_lists() {
    // categories in the Markdown header form a flow sequence that keeps their values
    for (content, category) in [
        ("Women's &quot;health&quot;", "Women's \"health\""),
        ("C:\\Temp", "C:\\Temp"),
        ("Editor's picks", "Editor's picks"),
    ] {
        let page = format!(
            "<html><head><title>T</title><meta property=\"article:section\" content=\"{content}\"/></head>\
             <body><article><p>Some body text with enough words to be extracted.</p></article></body></html>"
        );
        let result = zero(&page, |args| {
            args.output_format = Format::Markdown;
            args.with_metadata = true;
        })
        .unwrap();
        let line = result.lines().find_map(|line| line.strip_prefix("categories: ")).unwrap();
        // JSON is valid YAML: the double-quoted scalars parse the same way in both
        assert_eq!(serde_json::from_str::<Vec<String>>(line).unwrap(), [category], "{content}");
        let yaml = yaml_rust2::YamlLoader::load_from_str(&format!("categories: {line}")).unwrap().remove(0);
        assert_eq!(yaml["categories"][0].as_str(), Some(category), "{content}");
    }
}

#[test]
fn yoast_faq_block() {
    let lead = "The wrap dress is a dress with a front closure formed by wrapping one side across the other and knotting the attached ties that wrap around the back at the waist or fastening buttons. It was popularised in the seventies and has remained a wardrobe staple ever since, flattering many different body shapes thanks to its adjustable and forgiving cut. ".repeat(2);
    let page = format!(
        "<html><body><article><h1>Wrap dress</h1><p>{lead}</p><div class=\"schema-faq wp-block-yoast-faq-block\"><div class=\"schema-faq-section\" id=\"faq-question-1\"><strong class=\"schema-faq-question\">Who invented the wrap dress?</strong> <p class=\"schema-faq-answer\">It was popularised by Diane von Furstenberg in 1974.</p></div></div></article></body></html>"
    );
    assert!(zero(&page, |_| {}).unwrap().contains("Who invented the wrap dress?"));
    assert!(
        zero(&page, |args| {
            args.output_format = Format::Txt;
            args.include_formatting = Some(true);
        })
        .unwrap()
        .contains("### Who invented the wrap dress?")
    );
    assert!(zero(&page, xml_format).unwrap().contains("<head rend=\"h3\">Who invented the wrap dress?</head>"));
}

#[test]
fn include_formatting_markdown() {
    let doc = "<html><body><article><p>plain and <b>bold</b> text here.</p></article></body></html>";
    assert_eq!(
        zero(doc, |args| args.output_format = Format::Markdown).as_deref(),
        Some("plain and **bold** text here.")
    );
    assert_eq!(
        zero(doc, |args| {
            args.output_format = Format::Markdown;
            args.include_formatting = Some(false);
        })
        .as_deref(),
        Some("plain and bold text here.")
    );
    assert_eq!(
        zero(doc, |args| {
            args.output_format = Format::Txt;
            args.include_formatting = Some(true);
        })
        .as_deref(),
        Some("plain and **bold** text here.")
    );
}

#[test]
fn serializer_tail_spacing() {
    let cases = [
        ("<list><item><lb/>one</item></list>", "- one"),
        ("<list><item>\n  <lb/>one</item></list>", "- one"),
        ("<list><item>one<p><lb/>two</p></item></list>", "- one\ntwo"),
        ("<list><item>a<lb/>b<lb/>c</item></list>", "- a\nb\nc"),
        ("<list><item>\n  <hi rend='#b'>x</hi> y</item></list>", "- **x** y"),
        (
            "<list><item><ref target='s'>s</ref>: who use <ref target='b'>b</ref></item></list>",
            "- [s](s): who use [b](b)",
        ),
        ("<list><item>use <hi rend='#b'>bots</hi>, to resell.</item></list>", "- use **bots**, to resell."),
        ("<table><row><cell><p>x<lb/>y</p>z</cell></row></table>", "| x y z |"),
        ("<table><row><cell><list><item>a</item><item>b</item></list>z</cell></row></table>", "| a b z |"),
        ("<table><row><cell>use <hi rend='#b'>bots</hi>, x</cell></row></table>", "| use **bots**, x |"),
        ("<table><row><cell><hi rend='#b'>A</hi> <hi rend='#b'>B</hi>, x</cell></row></table>", "| **A B**, x |"),
        ("<table><row><cell>a<ref target='u'/> b</cell></row></table>", "| a b |"),
        ("<table><row><cell>x<p>y</p>z mid<p>w</p></cell></row></table>", "| x y z mid w |"),
        ("<list><item>a<p>b</p>c<p>d</p></item></list>", "- a b c d"),
        ("<list><item><lb/></item><item>b</item></list>", "- b"),
        ("<p><hi rend=\"#b\">a</hi><hi rend=\"#b\">b</hi><hi rend=\"#b\">c</hi> tail</p>", "**abc** tail"),
    ];
    for (body, expected) in cases {
        let doc = format!("<doc>{body}</doc>");
        assert_eq!(md(&doc, true), expected, "{body}");
        assert_eq!(md(&doc, false), expected.replace("**", ""), "{body}");
    }
}

#[test]
fn serializer_nested_lb_in_item_keeps_break() {
    let mut dom = Dom::new();
    let tree = xml_body(&mut dom, "<doc><list><item><p>para</p><p><lb/>second</p></item></list></doc>");
    assert!(trafilatura::xmlout::xml_to_text(&mut dom, Some(tree), true).contains("\nsecond"));
}

#[test]
fn serializer_nested_list_tail_stays_in_parent_item() {
    let mut dom = Dom::new();
    let tree = xml_body(
        &mut dom,
        "<doc><list><item>L1<list><item>L2<list><item>L3</item></list> t2</item></list> t1</item><item>n</item></list></doc>",
    );
    assert_eq!(
        trafilatura::xmlout::xml_to_text(&mut dom, Some(tree), true),
        "- L1\n  - L2\n    - L3\n\n    t2\n\n  t1\n- n\n"
    );
    assert_eq!(trafilatura::xmlout::xml_to_text(&mut dom, Some(tree), false), "- L1\n  - L2\n    - L3\nt2\nt1\n- n");
}

#[test]
fn extract_snippet() {
    let cases: [(&str, Format, bool, &str); 5] = [
        ("<ul><li>\n  <br>tail after break</li><li>x</li></ul>", Format::Markdown, false, "- tail after break\n- x"),
        (
            "<table><tr><td><strong>A</strong><br>\n<strong>B</strong>, x</td></tr></table>",
            Format::Markdown,
            true,
            "| **A** **B**, x |",
        ),
        ("<p><strong>A</strong><br><strong>B</strong></p>", Format::Markdown, false, "**A**\n\n**B**"),
        // underline has no markdown syntax (__ is bold), adjacent runs still merge
        ("<p><u>a</u><u>b</u> c</p>", Format::Markdown, false, "<u>ab</u> c"),
        // the parser nests the rest of the paragraph inside <wbr>
        ("<p>long<wbr>word and more</p>", Format::Txt, false, "longword and more"),
    ];
    for (body, format, tables, expected) in cases {
        let result = extract_doc(body, false, |args| {
            args.output_format = format;
            if tables {
                args.include_tables = true;
            }
        });
        assert_eq!(result.as_deref(), Some(expected), "{body}");
    }
}

#[test]
fn merge_with_parent_keeps_children() {
    // merged elements hand their children and tails to the parent (issue #966)
    let code = "<pre><code>def f():<br>    return 1<br>print(f())</code></pre>";
    for format in [Format::Xml, Format::XmlTei] {
        let out = extract_doc(&format!("{code}<p>text after the block</p>"), true, |args| {
            args.output_format = format;
            args.include_formatting = Some(true);
        })
        .unwrap();
        assert!(out.contains("def f():<lb/>    return 1<lb/>print(f())</code>"), "{format:?}: {out}");
        assert!(out.contains("text after the block"), "{format:?}: {out}");
    }
    let figure = "<figure>Caption words<table><tr><td>cell one</td><td>cell two</td></tr></table></figure>";
    let out = extract_doc(&format!("{figure}<p>text after the block</p>"), false, |args| {
        args.output_format = Format::XmlTei;
        args.include_formatting = Some(true);
        args.include_tables = true;
        args.fast = true;
        args.favor_recall = true;
        args.config = None;
    })
    .unwrap();
    for fragment in ["cell one", "cell two", "text after the block"] {
        assert!(out.contains(fragment), "{fragment}: {out}");
    }
}

#[test]
fn check_tei_merged_element_in_paragraph() {
    // a merged element inside a paragraph leaves no blocks in it (issue #966)
    for (body, text) in [
        ("<p>Skip to content <header><list><item>Contact Us</item></list></header></p>", "Skip to content Contact Us"),
        ("<p>A <header>head <lb/>x</header> tail</p>", "A head x tail"),
    ] {
        let mut dom = Dom::new();
        let tei =
            xmlread::fromstring(&mut dom, &format!("<TEI><text><body><div>{body}</div></body></text></TEI>"), false)
                .unwrap();
        let cleaned = trafilatura::xmlout::check_tei(&mut dom, tei, None);
        let para = dom.iter_tags(cleaned, &["p"])[0];
        assert!(dom.iter_tags(para, &["list", "item", "header"]).is_empty(), "{}", dom.to_xml(para));
        assert_eq!(trim(&dom.itertext(para).concat()), text);
        if body.contains("lb") {
            assert!(!dom.iter_tags(para, &["lb"]).is_empty());
        }
    }
}

#[test]
fn linebreak_before_inline_kept_in_xml() {
    for format in [Format::Xml, Format::XmlTei] {
        let out = extract_doc("<p>Rutgers University<br>\n<strong>Linda</strong></p>", false, |args| {
            args.output_format = format;
            args.include_formatting = Some(true);
        })
        .unwrap();
        assert!(out.contains("<p>Rutgers University<lb/><hi rend=\"#b\">Linda</hi></p>"), "{format:?}: {out}");
    }
}

fn markdown(page: &str) -> Option<String> {
    zero(page, |args| args.output_format = Format::Markdown)
}

#[test]
fn markdown_sup_sub_keep_boundary() {
    let sup = "<html><body><article><p>The layer has 100<sup>2</sup>=10000 nodes.</p></article></body></html>";
    let sub = "<html><body><article><p>Written 2011<sub>15ya</sub> in winter.</p></article></body></html>";
    assert_eq!(markdown(sup).as_deref(), Some("The layer has 100<sup>2</sup>=10000 nodes."));
    assert_eq!(markdown(sub).as_deref(), Some("Written 2011<sub>15ya</sub> in winter."));
    // flanking whitespace stays outside the tags, exactly as for the symmetric markers
    assert_eq!(
        markdown("<html><body><article><p>x <sup> 2 </sup> y</p></article></body></html>").as_deref(),
        Some("x  <sup>2</sup>  y")
    );
    assert_eq!(
        markdown("<html><body><article><p>x <b> 2 </b> y</p></article></body></html>").as_deref(),
        Some("x  **2**  y")
    );
}

#[test]
fn nested_element_tail_kept() {
    let cases = [
        (
            "<blockquote>lead <ul><li>one</li></ul> after</blockquote>",
            "<quote>lead <list rend=\"ul\"><item>one</item></list> after</quote>",
        ),
        (
            "<ul><li>First<ul><li>sub</li></ul>tail text</li><li>second</li></ul>",
            "<item>First<list rend=\"ul\"><item>sub</item></list>tail text</item>",
        ),
        ("<ul><li><p>para <b>x</b></p> trailing</li></ul>", "<item><p>para <hi rend=\"#b\">x</hi></p> trailing</item>"),
        (
            "<blockquote><p>para <b>x</b></p> trailing</blockquote>",
            "<quote><p>para <hi rend=\"#b\">x</hi></p> trailing</quote>",
        ),
        ("<ul><li><img alt='x'> caption</li></ul>", "<item> caption</item>"),
        ("<blockquote><img alt='x'> caption</blockquote>", "<quote> caption</quote>"),
        // quote children go through handle_textnode: br becomes lb, empty paragraphs vanish
        (
            "<blockquote>text<br><b>Author</b>, Site</blockquote>",
            "<quote>text<lb/><hi rend=\"#b\">Author</hi>, Site</quote>",
        ),
        ("<blockquote><p></p>embed caption</blockquote>", "<quote>embed caption</quote>"),
    ];
    for (body, expected) in cases {
        let result = extract_doc(body, true, |args| {
            xml_format(args);
            args.include_formatting = Some(true);
            args.include_images = true;
        })
        .unwrap();
        assert!(result.contains(expected), "{body}: {result}");
    }
}

#[test]
fn inline_quotation_stays_in_its_paragraph() {
    let cases = [
        ("<p>He said <q>hello there</q> loudly.</p>", "He said hello there loudly."),
        ("<p>See <q>a <b>bold</b> claim</q> here.</p>", "See a **bold** claim here."),
        ("<p>She wrote <q>he said <q>no</q> twice</q> today.</p>", "She wrote he said no twice today."),
        ("<p>He said \u{201c}<q>hello there</q>\u{201d} loudly.</p>", "He said \u{201c}hello there\u{201d} loudly."),
    ];
    for (body, expected) in cases {
        let formatted = md_inline(body, |_| {});
        assert!(formatted.lines().any(|line| line == expected), "{body}: {formatted}");
        let plain = extract_doc(body, true, |args| args.output_format = Format::Txt).unwrap();
        assert!(plain.lines().any(|line| line == expected.replace("**", "")), "{body}: {plain}");
    }
}

#[test]
fn prefixed_tag_unwrapped() {
    let cases = [
        ("<ul><li>x <o:p>y</o:p> z</li></ul>", "<ul><li>x y z</li></ul>"),
        ("<blockquote>x <o:p>y</o:p> z</blockquote>", "<blockquote>x y z</blockquote>"),
        ("<pre>x <fb:like>y</fb:like> z</pre>", "<pre>x y z</pre>"),
    ];
    for (body, unwrapped) in cases {
        for format in [Format::Txt, Format::Xml, Format::Markdown] {
            let result = extract_doc(body, true, |args| args.output_format = format);
            assert!(result.is_some(), "{body}");
            assert_eq!(result, extract_doc(unwrapped, true, |args| args.output_format = format), "{body} {format:?}");
        }
    }
}

#[test]
fn prefixed_tag_in_paragraph_xml_output() {
    let text = "Some article text. ".repeat(30);
    let result = common::extract(
        &format!("<html><body><article><p>{text}</p><div>x <o:p>y</o:p> z</div></article></body></html>"),
        xml_format,
    )
    .unwrap();
    assert!(result.contains("<p>x y z</p>"), "{result}");
}

#[test]
fn srcless_graphic_dropped_text_kept() {
    let mut dom = Dom::new();
    let quote = xml_body(&mut dom, "<quote>a<graphic/></quote>");
    let quote = trafilatura::main_extractor::handle_quotes(&mut dom, quote, &options()).unwrap();
    assert_eq!(dom.to_xml(quote), "<quote>a</quote>");
    let paragraph = xml_body(&mut dom, "<p>a<graphic/>b</p>");
    let mut potential = catalog();
    potential.insert("graphic".to_owned());
    let paragraph =
        trafilatura::main_extractor::handle_paragraphs(&mut dom, paragraph, &potential, &options()).unwrap();
    assert_eq!(dom.itertext(paragraph).concat(), "ab");
}

#[test]
fn nested_block_tail_kept() {
    let cases = [
        ("<quote>a<list><item/></list> b</quote>", "<quote>a b</quote>"),
        ("<quote>a<p><hi/></p> b</quote>", "<quote>a b</quote>"),
        ("<quote>a<list><item/></list> </quote>", "<quote>a</quote>"),
        ("<quote>a<list><item/></list>b</quote>", "<quote>a b</quote>"),
        ("<quote>a <list><item/></list>b</quote>", "<quote>a b</quote>"),
        ("<quote>a<graphic/>b</quote>", "<quote>ab</quote>"),
        ("<table><tr><td>x<list><item/></list> b</td></tr></table>", "<table><row><cell>x b</cell></row></table>"),
        ("<table><tr><td>x<list><item/></list> </td></tr></table>", "<table><row><cell>x</cell></row></table>"),
        (
            "<table><tr><td>x<list><item>i</item></list> b</td></tr></table>",
            "<table><row><cell>x<list><item>i</item></list> b</cell></row></table>",
        ),
    ];
    for (block, expected) in cases {
        let mut dom = Dom::new();
        let element = xml_body(&mut dom, block);
        let result = if dom.is(element, "quote") {
            trafilatura::main_extractor::handle_quotes(&mut dom, element, &options())
        } else {
            let mut potential = catalog();
            potential.insert("table".to_owned());
            let recall = Options { focus: trafilatura::settings::Focus::Recall, ..options() };
            trafilatura::main_extractor::handle_table(&mut dom, element, &potential, &recall)
        };
        assert_eq!(dom.to_xml(result.unwrap()), expected, "{block}");
    }
}

#[test]
fn block_in_inline_wrapper_in_cell() {
    let cases = [
        ("<b><div>Block in bold</div></b>", false, "| Block in bold | y |"),
        ("<a href=\"/x\"><p>Block in link</p></a>", true, "| Block in link | y |"),
        ("<a href=\"/x\"><b>bold</b><p>after</p></a>", true, "| [**bold**](/x) after | y |"),
    ];
    for (cell, links, expected) in cases {
        let output =
            table_md(&format!("<table><tr><td>{cell}</td><td>y</td></tr></table>"), |args| args.include_links = links)
                .unwrap();
        assert_eq!(output.lines().last(), Some(expected), "{cell}: {output}");
    }
}

#[test]
fn markdown_empty_sup_sub_are_dropped() {
    for tag in ["sup", "sub"] {
        let doc = format!("<html><body><article><p>a<{tag}></{tag}>b</p></article></body></html>");
        assert_eq!(markdown(&doc).as_deref(), Some("ab"), "{tag}");
    }
    let footnote =
        "<html><body><article><p>Fact<sup><img src=\"x.png\"/></sup> follows here.</p></article></body></html>";
    assert_eq!(markdown(footnote).as_deref(), Some("Fact follows here."));
    let tailed = "<html><body><article><p>alpha<sup></sup>beta gamma.</p></article></body></html>";
    assert_eq!(markdown(tailed).as_deref(), Some("alphabeta gamma."));
    let precise = zero(tailed, |args| {
        args.output_format = Format::Markdown;
        args.favor_precision = true;
    });
    assert_eq!(precise.as_deref(), Some("alphabeta gamma."));
}

/// `extract_with_metadata(html, **kwargs)`: the document with its text in the output format.
fn with_metadata(html: &str, set: impl FnOnce(&mut Args)) -> Option<Document> {
    let mut args = Args::default();
    set(&mut args);
    trafilatura::extract_with_metadata(html, &args.options(), &[], args.record_id.as_deref())
        .map(|(_, document)| document)
}

#[test]
fn extract_with_metadata_documents() {
    let url = "http://aa.bb/cc.html";
    let page = "<html>
        <head></head>
        <body>
        <article>
        <p>AAA, <p>BBB</p>, CCC.</p>
        </article>
        </body>
        </html>
    ";
    let document = with_metadata(page, |args| {
        args.output_format = Format::Txt;
        args.include_formatting = Some(true);
        args.fast = true;
        args.url = Some(url.to_owned());
    })
    .unwrap();
    let content = document.text.clone().unwrap();
    assert!(content.contains("AAA") && content.contains("BBB") && content.contains("CCC"));
    assert_eq!(document.url.as_deref(), Some(url));
    assert_eq!(document.date, None);
    assert_eq!(document.title, None);

    let page = "<html>
        <head><title>title</title></head>
        <body>
        <article>
        <div>May 24, 2021</div>
        <p>AAA, <p>BBB</p>, CCC.</p>
        </article>
        </body>
        </html>
    ";
    let document = with_metadata(page, |args| {
        args.output_format = Format::Txt;
        args.include_formatting = Some(true);
        args.fast = true;
        args.url = Some(url.to_owned());
    })
    .unwrap();
    let content = document.text.clone().unwrap();
    assert!(content.contains("AAA") && content.contains("BBB") && content.contains("CCC"));
    assert_eq!(document.url.as_deref(), Some(url));
    assert_eq!(document.date.as_deref(), Some("2021-05-24"));
    assert_eq!(document.title.as_deref(), Some("title"));

    let document = with_metadata(page, |args| {
        args.output_format = Format::Xml;
        args.config = Some(zero_config());
    })
    .unwrap();
    assert_eq!(document.raw_text.as_deref(), Some("AAA, BBB , CCC."));
    assert_eq!(document.fingerprint.as_deref(), Some("ee7d2fb6fcf2837d"));
    let content = document.text.unwrap();
    assert!(content.contains("AAA") && content.contains("BBB") && content.contains("CCC"));

    let page = "<html>
        <head><meta http-equiv=\"content-language\" content=\"es\"></head>
        <body>
        <article>
        <p>AAA, <p>BBB</p>, CCC.</p>
        </article>
        </body>
        </html>
    ";
    assert!(
        with_metadata(page, |args| {
            args.target_language = Some("en".to_owned());
            args.fast = true;
        })
        .is_none()
    );
    // the python format is for bare_extraction only
    let refused = std::panic::catch_unwind(|| with_metadata(page, |args| args.output_format = Format::Python));
    assert!(refused.is_err());
}

#[test]
fn sanitize_tree_normalizes_images() {
    let mut dom = Dom::new();
    let tree = trafilatura::parse::fromstring(
        &mut dom,
        r#"<html><body><p>a<img data-src="x.jpg" class="c" alt="Arm, 8" Dynamic Links, 12" Post">b<img alt="y">c</p></body></html>"#,
    )
    .unwrap();
    let options = Options { images: true, ..options() };
    let (tree, _) = trafilatura::external::sanitize_tree(&mut dom, tree, &options);
    let graphics: Vec<Vec<(String, String)>> = dom
        .iter_tags(tree, &["graphic"])
        .into_iter()
        .map(|graphic| {
            let mut attrs = dom.attrs(graphic).to_vec();
            attrs.sort();
            attrs
        })
        .collect();
    assert_eq!(graphics, [vec![("alt".to_owned(), "Arm, 8".to_owned()), ("src".to_owned(), "x.jpg".to_owned())]]);
    assert_eq!(dom.itertext(tree).concat(), "abc");
}

#[test]
fn external_components() {
    let options = Options { tables: true, ..options() };
    let sanitized = |html: &str, options: &Options| {
        let mut dom = Dom::new();
        let tree = trafilatura::parse::fromstring(&mut dom, html).unwrap();
        let (tree, text) = trafilatura::external::sanitize_tree(&mut dom, tree, options);
        (dom, tree, text)
    };
    // remove unwanted elements
    assert_eq!(sanitized("<html><body><footer>Test text</footer></body></html>", &options).2.chars().count(), 0);
    assert!(
        sanitized("<html><body><table><th>Test text</th><tr><td>Test</td></tr></table></body></html>", &options)
            .2
            .chars()
            .count()
            > 0
    );
    // strip fancy tags while including links and images
    let page = r#"<html><body><p>Text here <fancy>Test text</fancy><a href="">with a link</a>.</p><img src="test.jpg"/></body></html>"#;
    let (dom, tree, _) = sanitized(page, &options);
    assert_eq!(dom.len(tree), 1);
    let linked = Options { links: true, images: true, ..options };
    let (dom, tree, _) = sanitized(page, &linked);
    let tags: std::collections::HashSet<String> =
        dom.iter(tree).into_iter().map(|elem| dom.tag(elem).to_owned()).collect();
    assert!(tags.contains("graphic") && tags.contains("ref"), "{tags:?}");
    if LANGID {
        let doc = format!("<html><body>{}</body></html>", "<p>Non è inglese.</p>".repeat(20));
        assert!(common::extract(&doc, |args| args.target_language = Some("en".to_owned())).is_none());
    }
    // no tables
    let page = resource("apache.html");
    let with_tables = |tables: bool| common::extract(&page, |args| args.include_tables = tables).unwrap();
    assert!(with_tables(true).contains("localhost:80"));
    assert!(!with_tables(false).contains("localhost:80"));
    let page = resource("scam.html");
    for fast in [true, false] {
        let result = zero(&page, |args| {
            args.fast = fast;
            args.include_tables = false;
        });
        assert_eq!(result.as_deref(), Some(""), "fast={fast}");
    }
    // invalid XML attributes: a namespace colon in an attribute name (issue #375) is stripped
    let bad_xml = r#"<p>Testing</p><ul style="" padding:1px; margin:15px""><b>Features:</b> <li>Saves the cost of two dedicated phone lines.</li> al station using Internet or cellular technology.</li> <li>Requires no change to the existing Fire Alarm Control Panel configuration. The IPGSM-4G connects directly to the primary and secondary telephone ports.</li>"#;
    assert!(common::extract(bad_xml, xml_format).unwrap().contains("Features"));
}

#[test]
#[cfg(feature = "langid")]
fn wrong_language_discarded() {
    let doc =
        format!("<html><body>{}</body></html>", "<p>Questo testo non è affatto in lingua inglese.</p>".repeat(20));
    assert!(zero(&doc, |args| args.target_language = Some("en".to_owned())).is_none());
}

#[test]
#[cfg(feature = "langid")]
fn language_in_metadata() {
    let doc = format!(
        "<html><body>{}</body></html>",
        "<p>This is a perfectly ordinary English sentence about the weather today.</p>".repeat(20)
    );
    assert_eq!(with_metadata(&doc, |args| args.config = Some(zero_config())).unwrap().language.as_deref(), Some("en"));
    let json = zero(&doc, |args| {
        args.output_format = Format::Json;
        args.with_metadata = true;
    })
    .unwrap();
    assert!(json.contains("\"language\": \"en\""));
}

#[test]
fn sanitize_tree_absolutizes_links() {
    let mut dom = Dom::new();
    let tree = trafilatura::parse::fromstring(
        &mut dom,
        &format!("<html><body><p><a href=\"/path/page\">link</a> {}</p></body></html>", "padding ".repeat(10)),
    )
    .unwrap();
    let options = Options { url: Some("https://www.example.org".to_owned()), links: true, ..options() };
    let (tree, _) = trafilatura::external::sanitize_tree(&mut dom, tree, &options);
    let targets: Vec<&str> =
        dom.iter_tags(tree, &["ref"]).into_iter().filter_map(|elem| dom.get(elem, "target")).collect();
    assert!(targets.contains(&"https://www.example.org/path/page"), "{targets:?}");
}

fn image(html: &str) -> Option<(Dom, Node)> {
    let mut dom = Dom::new();
    let tree = trafilatura::parse::fromstring(&mut dom, html).unwrap();
    trafilatura::main_extractor::handle_image(&mut dom, tree, None).map(|found| (dom, found))
}

#[test]
fn images() {
    use trafilatura::utils::is_image_file;
    assert!(!is_image_file(None));
    assert!(!is_image_file(Some("")));
    assert!(is_image_file(Some("test.jpg")));
    // extensions are case-insensitive by convention (camera output IMG_1234.JPG)
    assert!(is_image_file(Some("test.JPG")));
    assert!(is_image_file(Some("PIC.PNG")));
    assert!(is_image_file(Some("photo.JPEG")));
    assert!(!is_image_file(Some("test.txt")));
    assert!(!is_image_file(Some("test.TXT")));
    assert!(!is_image_file(Some(&"test.jpg".repeat(2000))));
    // long data URI below the threshold: no extension
    assert!(!is_image_file(Some(&format!("data:image/png;base64,{}", "A".repeat(8000)))));
    assert!(is_image_file(Some(&format!("{}.png", "A".repeat(8000)))));
    // tag with attributes
    assert!(image("<img src=\"test.jpg\"/>").is_some());
    assert!(image("<img data-src=\"test.jpg\" alt=\"text\" title=\"a title\"/>").is_some());
    assert!(image("<img other=\"test.jpg\"/>").is_none());
    // HTML conversion
    let mut dom = Dom::new();
    let graphic = dom.element("graphic");
    assert!(handle_textelem(&mut dom, graphic, &Default::default(), &options()).is_none());
    let page = resource("http_sample.html");
    assert!(!common::extract(&page, |_| {}).unwrap().contains("![Example image](test.jpg)"));
    let result = common::extract(&page, |args| {
        args.include_images = true;
        args.fast = true;
    })
    .unwrap();
    assert!(result.contains("![Example image](test.jpg)"), "{result}");
    let result = zero(&page, |args| {
        args.include_images = true;
        args.fast = true;
        xml_format(args);
    })
    .unwrap();
    assert!(result.contains("<graphic src=\"test.jpg\" title=\"Example image\"/>"), "{result}");

    let img = |body: &str, url: Option<&str>| {
        extract_doc(body, false, |args| {
            args.include_images = true;
            args.fast = true;
            args.url = url.map(str::to_owned);
        })
        .unwrap_or_default()
    };
    assert_eq!(img("<img data-src=\"test.jpg\" alt=\"text\" title=\"a title\"/>", None), "![a title text](test.jpg)");
    assert_eq!(
        img("<p><img data-src=\"test.jpg\" alt=\"text\" title=\"a title\"/></p>", None),
        "![a title text](test.jpg)"
    );
    assert_eq!(img("<p><img other=\"test.jpg\" alt=\"text\" title=\"a title\"/></p>", None), "");
    assert_eq!(
        img("<div><p><img data-src=\"test.jpg\" alt=\"text\" title=\"a title\"/></p></div>", None),
        "![a title text](test.jpg)"
    );
    assert_eq!(
        img("<div><p><img data-src-small=\"test.jpg\" alt=\"text\" title=\"a title\"/></p></div>", None),
        "![a title text](test.jpg)"
    );
    assert_eq!(
        img("<div><p><img src=\"https://a.b/test.jpg\" alt=\"text\" title=\"a title\"/></p></div>", None),
        "![a title text](https://a.b/test.jpg)"
    );
    let url = Some("http://a.b/c/d.html");
    for (src, expected) in [
        ("//a.b/test.jpg", "http://a.b/test.jpg"),
        ("/a.b/test.jpg", "http://a.b/a.b/test.jpg"),
        ("./a.b/test.jpg", "http://a.b/c/a.b/test.jpg"),
        ("../a.b/test.jpg", "http://a.b/a.b/test.jpg"),
    ] {
        let body = format!("<div><p><img src=\"{src}\" alt=\"text\" title=\"a title\"/></p></div>");
        assert_eq!(img(&body, url), format!("![a title text]({expected})"), "{src}");
    }
    assert!(image("<img src=\"data:image/jpeg;base64,iVBORw0KGgoAAAANSUhEUgAAAAUAAAAFCAYAAACNbyblAAAAHElEQVQI12P4//8/w38GIAXDIBKE0DHxgljNBAAO9TXL0Y4OHwAAAABJRU5ErkJggg==\" alt=\"text\"></img>").is_none());
    // CNN example
    let (dom, found) = image(r#"<img class="media__image media__image--responsive" alt="Harry and Meghan last March, in their final royal engagement." data-src-mini="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-small-169.jpg" data-src-xsmall="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-medium-plus-169.jpg" data-src-small="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-large-169.jpg" data-src-medium="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-exlarge-169.jpg" data-src-large="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-super-169.jpg" data-src-full16x9="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-full-169.jpg" data-src-mini1x1="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-small-11.jpg" data-demand-load="loaded" data-eq-pts="mini: 0, xsmall: 221, small: 308, medium: 461, large: 781" src="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-exlarge-169.jpg" data-eq-state="mini xsmall small medium" data-src="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-exlarge-169.jpg">"#).unwrap();
    assert!(dom.has(found, "alt") && dom.has(found, "src"));
    // modified CNN example
    let (dom, found) = image(r#"<img class="media__image media__image--responsive" alt="Harry and Meghan last March, in their final royal engagement." data-src-mini="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-small-169.jpg" data-src-xsmall="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-medium-plus-169.jpg" data-src-small="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-large-169.jpg" data-src-medium="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-exlarge-169.jpg" data-src-large="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-super-169.jpg" data-src-full16x9="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-full-169.jpg" data-src-mini1x1="//cdn.cnn.com/cnnnext/dam/assets/210307091919-harry-meghan-commonwealth-day-small-11.jpg" data-demand-load="loaded" data-eq-pts="mini: 0, xsmall: 221, small: 308, medium: 461, large: 781">"#).unwrap();
    assert!(dom.has(found, "alt") && dom.has(found, "src"));
    assert!(dom.get_or_empty(found, "src").starts_with("http"));
}

fn lazy_image(img: &str) -> String {
    extract_doc(&format!("<p>{img}</p>"), false, |args| {
        args.include_images = true;
        args.fast = true;
        args.url = Some("https://a.b/c.html".to_owned());
    })
    .unwrap_or_default()
}

#[test]
fn images_lazy_loading() {
    let cases = [
        ("<img src=\"/blank.gif\" data-lazy-src=\"/pic.jpg\">", "https://a.b/pic.jpg"),
        ("<img src=\"/blank.gif\" data-original=\"/pic.jpg\">", "https://a.b/pic.jpg"),
        ("<img src=\"/blank.gif\" data-lazy-src=\" /pic.jpg \">", "https://a.b/pic.jpg"),
        ("<img data-srcset=\"/pic.jpg 800w, /pic-2x.jpg 1600w\">", "https://a.b/pic.jpg"),
        ("<img srcset=\"/pic.jpg 800w, /pic-2x.jpg 1600w\">", "https://a.b/pic.jpg"),
        ("<img srcset=\"/pic.jpg, /pic-2x.jpg 2x\">", "https://a.b/pic.jpg"),
        ("<img srcset=\"/w_115,h_115/pic.jpg 115w, /w_230,h_230/pic.jpg 230w\">", "https://a.b/w_115,h_115/pic.jpg"),
        // a real src wins over srcset candidates
        ("<img src=\"/main.jpg\" srcset=\"/pic.jpg 800w, /pic-2x.jpg 1600w\">", "https://a.b/main.jpg"),
    ];
    for (img, expected) in cases {
        assert_eq!(lazy_image(img), format!("![]({expected})"), "{img}");
    }
}

#[test]
fn images_picture_noscript_placeholders() {
    let cases = [
        ("<picture><source srcset=\"/pic.webp\"><img></picture>", "![](https://a.b/pic.webp)"),
        // a closed <source /> makes the <img> its sibling, not its child
        ("<picture><source srcset=\"/pic.webp\" /><img></picture>", "![](https://a.b/pic.webp)"),
        ("<img class=\"lazy\"><noscript><img src=\"/pic.jpg\"></noscript>", "![](https://a.b/pic.jpg)"),
        ("<img src=\"/blank.gif\" srcset=\"/pic.jpg 800w\">", "![](https://a.b/pic.jpg)"),
        ("<img data-srcset-webp=\"/pic.webp 1x, /pic-2x.webp 2x\">", "![](https://a.b/pic.webp)"),
        // a lazy-loaded image is not repeated by its <noscript> copy
        ("<img data-src=\"/pic.jpg\"><noscript><img src=\"/pic.jpg\"></noscript>", "![](https://a.b/pic.jpg)"),
        // also when the lazy-loaded image is wrapped in another element
        (
            "<span><img data-src=\"/pic.jpg\"></span><noscript><img src=\"/pic.jpg\"></noscript>",
            "![](https://a.b/pic.jpg)",
        ),
        // a tracking pixel stays out
        ("<noscript><img src=\"/track.gif\" width=\"1\" height=\"1\"></noscript>", ""),
        // a <picture> with a real src keeps it
        ("<picture><source srcset=\"/pic.webp\"><img src=\"/main.jpg\"></picture>", "![](https://a.b/main.jpg)"),
        // only file names starting with a placeholder word count, and they stay a last resort
        ("<img src=\"/track-spacer.jpg\">", "![](https://a.b/track-spacer.jpg)"),
        ("<img src=\"/blank.gif\">", "![](https://a.b/blank.gif)"),
    ];
    for (img, expected) in cases {
        assert_eq!(lazy_image(img), expected, "{img}");
    }
}

#[test]
fn links() {
    let options = Options::with_config(zero_config());
    let mut dom = Dom::new();
    let reference = dom.element("ref");
    assert!(handle_textelem(&mut dom, reference, &Default::default(), &options).is_none());
    let anchor = trafilatura::parse::fromstring(&mut dom, "<a href=\"testlink.html\">Test link text.</a>").unwrap();
    assert!(trafilatura::main_extractor::handle_formatting(&mut dom, anchor, &options).is_some());
    // empty link
    assert!(common::extract("<html><body><p><a></a><b>Some text.</b></p></body></html>", |_| {}).is_some());
    // link with target
    let page = "<html><body><p><a href=\"testlink.html\">Test link text.</a> This part of the text has to be long enough.</p></body></html>";
    assert!(!common::extract(page, |_| {}).unwrap().contains("testlink.html"));
    let linked = |page: &str, url: Option<&str>| {
        zero(page, |args| {
            args.include_links = true;
            args.fast = true;
            args.url = url.map(str::to_owned);
        })
        .unwrap()
    };
    assert!(
        linked(page, None).contains("[Test link text.](testlink.html) This part of the text has to be long enough.")
    );
    // relative link conversion
    assert!(linked(page, Some("https://www.example.com/")).contains(
        "[Test link text.](https://www.example.com/testlink.html) This part of the text has to be long enough."
    ));
    // malformed target or page URL, target kept as is
    let page = "<html><body><p><a href=\"http://[::1\">Test link text.</a> This part of the text has to be long enough.</p></body></html>";
    for url in ["https://www.example.com/", "https://ex]ample.org/"] {
        let result = linked(page, Some(url));
        assert!(
            result.contains("[Test link text.](http://[::1) This part of the text has to be long enough."),
            "{url}: {result}"
        );
    }
    // link without target
    let page = "<html><body><p><a>Test link text.</a> This part of the text has to be long enough.</p></body></html>";
    assert!(linked(page, None).contains("[Test link text.] This part of the text has to be long enough."));
    let page = "<html><body><article><a>Segment 1</a><h1><a>Segment 2</a></h1><p>Segment 3</p></article></body></html>";
    let result = zero(page, |args| {
        xml_format(args);
        args.include_links = true;
        args.fast = true;
    })
    .unwrap();
    assert!(result.contains('1') && result.contains('2') && result.contains('3'));
    let page = resource("http_sample.html");
    assert!(!zero(&page, |_| {}).unwrap().contains("testlink.html"));
    assert!(linked(&page, None).contains("[link](testlink.html)"));
    let result = zero(&page, |args| {
        xml_format(args);
        args.include_links = true;
        args.fast = true;
    })
    .unwrap();
    assert!(result.contains("<ref target=\"testlink.html\">link</ref>"));
    // license link
    let result = zero(
        "<html><body><p>Test text under <a rel=\"license\" href=\"\">CC BY-SA license</a>.</p></body></html>",
        |args| {
            xml_format(args);
            args.include_links = true;
            args.fast = true;
            args.with_metadata = true;
        },
    )
    .unwrap();
    assert!(result.contains("license=\"CC BY-SA license\""), "{result}");
    // link in p, length threshold
    let page = format!("<html><body><article><p><a>f{}</a></p></article></body></html>", "abcd".repeat(20));
    assert!(zero(&page, |args| args.fast = true).unwrap().contains("abc"));
    let precise = zero(&page, |args| {
        args.fast = true;
        args.favor_precision = true;
    });
    assert_eq!(precise.as_deref(), Some(""));
}

#[test]
fn links_relative_to_page() {
    let cases = [
        // relative to the page, not to the host
        ("", "sibling.html", "https://example.org/a/b/sibling.html"),
        ("", "../up.html", "https://example.org/a/up.html"),
        ("", "#part", "https://example.org/a/b/page.html#part"),
        ("", "/root.html", "https://example.org/root.html"),
        ("<base target=\"_blank\">", "sibling.html", "https://example.org/a/b/sibling.html"),
        // <base href>, absolute or relative to the page
        ("<base href=\"https://cdn.example.net/docs/\">", "file.html", "https://cdn.example.net/docs/file.html"),
        ("<base href=\"/docs/\">", "file.html", "https://example.org/docs/file.html"),
        ("<base href=\"../\">", "file.html", "https://example.org/a/file.html"),
        // unusable <base href>: the page URL is used
        ("<base href=\"javascript:void(0)\">", "file.html", "https://example.org/a/b/file.html"),
        ("<base href=\"ftp://x.org/\">", "file.html", "https://example.org/a/b/file.html"),
    ];
    for (head, href, expected) in cases {
        let page = format!(
            "<html><head>{head}</head><body><p><a href=\"{href}\">Test link text.</a> This part of the text has to be long enough.</p></body></html>"
        );
        let result = zero(&page, |args| {
            args.url = Some("https://example.org/a/b/page.html".to_owned());
            args.include_links = true;
            args.fast = true;
        })
        .unwrap();
        assert!(
            result.contains(&format!("[Test link text.]({expected}) This part of the text has to be long enough.")),
            "{head} {href}: {result}"
        );
    }
}

#[test]
fn images_relative_to_page() {
    let cases = [
        (
            "<base href=\"https://cdn.example.net/docs/\">",
            "<p><img src=\"pic.jpg\"/></p>",
            "https://cdn.example.net/docs/pic.jpg",
        ),
        ("<base href=\"/docs/\">", "<p><img src=\"pic.jpg\"/></p>", "https://example.org/docs/pic.jpg"),
        // images in headings
        ("", "<h2><img src=\"icon.png\"/>Heading</h2>", "https://example.org/a/b/icon.png"),
        ("<base href=\"/docs/\">", "<h2><img src=\"icon.png\"/>Heading</h2>", "https://example.org/docs/icon.png"),
    ];
    for (head, body, expected) in cases {
        let page = format!(
            "<html><head>{head}</head><body><article>{body}<p>This part of the text has to be long enough.</p></article></body></html>"
        );
        let result = zero(&page, |args| {
            args.url = Some("https://example.org/a/b/page.html".to_owned());
            args.include_images = true;
            args.fast = true;
        })
        .unwrap();
        assert!(result.contains(&format!("![]({expected})")), "{head} {body}: {result}");
    }
}

#[test]
fn links_reference_format() {
    // numbered links: [text][n] references, the definitions appended each once
    let doc = "<html><body><article><p>See <a href=\"https://a.org/x\">one</a>, \
               <a href=\"https://b.org/y z\">two</a>, <a>plain</a> and \
               <a href=\"https://a.org/x\">one again</a>.</p></article></body></html>";
    let expected =
        "See [one][1], [two][2], plain and [one again][1].\n\n[1]: https://a.org/x\n[2]: <https://b.org/y z>";
    for format in [Format::Markdown, Format::Txt] {
        let result = zero(doc, |args| {
            args.output_format = format;
            args.link_references = true;
        });
        assert_eq!(result.as_deref(), Some(expected), "{format:?}");
    }
}

#[test]
fn links_reference_preserves_inline() {
    // links without references stay inline; the fork's invalid values (a string, a number) cannot
    // be given to a flag
    let doc = "<html><body><article><p>Read <a href=\"https://a.org/x\">one</a>.</p></article></body></html>";
    let result = zero(doc, |args| {
        args.output_format = Format::Markdown;
        args.include_links = true;
    });
    assert_eq!(result.as_deref(), Some("Read [one](https://a.org/x)."));
}

#[test]
fn links_reference_block_wrapper() {
    // links wrapping blocks, which do not render, take no reference number
    let doc = "<html><body><article>\
               <p>Read the <a href=\"https://a.org/\">first link</a> here.</p>\
               <a href=\"https://b.org/\"><p><b>Book a demo</b> to see the platform.</p></a>\
               <p>Read the <a href=\"https://c.org/\">third link</a> here.</p>\
               </article></body></html>";
    let result = zero(doc, |args| {
        args.output_format = Format::Markdown;
        args.link_references = true;
    });
    assert_eq!(
        result.as_deref(),
        Some(
            "Read the [first link][1] here.\n\n\nRead the [third link][2] here.\n\n[1]: https://a.org/\n[2]: https://c.org/"
        )
    );
}

#[test]
fn links_javascript_target() {
    // javascript: targets are dropped, the link text stays (#1203)
    let text = "Some text for the article body. ".repeat(10);
    for (href, expected) in [
        ("javascript:void(0)", "Click [this] now."),
        ("javascript:;", "Click [this] now."),
        (" JavaScript:openWindow('x')", "Click [this] now."),
        ("/page", "Click [this](https://example.org/page) now."),
        ("mailto:info@example.org", "Click [this](mailto:info@example.org) now."),
        ("https://example.org/javascript:x", "Click [this](https://example.org/javascript:x) now."),
    ] {
        let page = format!(
            "<html><body><article><p>{text}</p><p>Click <a href=\"{href}\">this</a> now.</p></article></body></html>"
        );
        let run = |format: Format| {
            common::extract(&page, |args| {
                args.url = Some("https://example.org/a".to_owned());
                args.output_format = format;
                args.include_links = true;
            })
            .unwrap()
        };
        assert_eq!(run(Format::Markdown).lines().last(), Some(expected), "{href}");
        for format in [Format::Xml, Format::Html] {
            let result = run(format);
            assert_eq!(
                result.to_lowercase().contains("javascript:"),
                href.contains("javascript:x"),
                "{href}: {result}"
            );
        }
    }
}

#[test]
fn links_relative_to_base_without_page_url() {
    let cases = [
        ("<base href=\"https://cdn.example.net/docs/\">", "https://cdn.example.net/docs/file.html"),
        ("<base href=\"/docs/\">", "file.html"),
        ("", "file.html"),
    ];
    for (head, expected) in cases {
        let page = format!(
            "<html><head>{head}</head><body><p><a href=\"file.html\">Test link text.</a> This part of the text has to be long enough.</p></body></html>"
        );
        let result = zero(&page, |args| {
            args.include_links = true;
            args.fast = true;
        })
        .unwrap();
        assert!(
            result.contains(&format!("[Test link text.]({expected}) This part of the text has to be long enough.")),
            "{head}: {result}"
        );
    }
}

#[test]
fn empty_anchor_keeps_heading_text() {
    let paragraph = "Lorem ipsum dolor sit amet consectetur adipiscing elit. ".repeat(5);
    let page = format!(
        "<html><body><article><h2><a href=\"#install\"></a>Installation</h2><p>{paragraph}</p></article></body></html>"
    );
    let result = |format: Format| {
        common::extract(&page, |args| {
            args.output_format = format;
            args.include_links = true;
        })
        .unwrap()
    };
    assert!(result(Format::Markdown).starts_with("## Installation"));
    assert!(result(Format::Txt).starts_with("Installation"));
    assert!(result(Format::Json).contains("\"text\": \"Installation"));
}

#[test]
fn heading_permalink_symbols() {
    let headings = [
        "Install<a class=\"headerlink\" href=\"#install\">¶</a>ation",
        "<a class=\"doc-anchor\" href=\"#installation\">§</a>Installation",
        "Install<a class=\"extra headerlink extra\" href=\"#install\"> ¶ </a>ation",
        "Install<span><a class=\"headerlink\" href=\"#install\">¶</a></span>ation",
        "<span><a class=\"doc-anchor\" href=\"#installation\">§</a>Install</span>ation",
        "Install<em><a class=\"extra headerlink\" href=\"#install\"> ¶ </a></em>ation",
        "Install<em><span><a class=\"headerlink\" href=\"#install\">¶</a></span></em>ation",
    ];
    let paragraph = "Some text. ".repeat(30);
    for links in [false, true] {
        for heading in headings {
            let document = format!("<html><body><article><h2>{heading}</h2><p>{paragraph}</p></article></body></html>");
            for format in [Format::Markdown, Format::Txt, Format::Xml] {
                let result = common::extract(&document, |args| {
                    args.output_format = format;
                    args.include_links = links;
                })
                .unwrap();
                let ok = match format {
                    Format::Markdown => result.starts_with("## Installation\n"),
                    Format::Txt => result.starts_with("Installation\n"),
                    _ => result.contains("<head rend=\"h2\">Installation</head>"),
                };
                assert!(ok, "{heading} {format:?} links={links}: {result}");
            }
        }
    }
}

#[test]
fn heading_permalink_symbols_preserve_content() {
    let contents = [
        "<h2>Read<a class=\"headerlink\" href=\"https://example.org/#section\">§</a></h2>",
        "<h2>Read<a class=\"not-headerlink\" href=\"#section\">¶</a></h2>",
        "<h2>Read<a href=\"#section\">§</a></h2>",
        "<h2>Read<a class=\"headerlink\" href=\"\">¶</a></h2>",
        "<h2>Read<a class=\"headerlink\" href=\"#\">§</a></h2>",
        "<h2>Literal ¶ and §</h2>",
        "<p>Prose<a class=\"headerlink\" href=\"#section\">¶</a> and §</p>",
        "<h2>Read<span><a class=\"headerlink\" href=\"https://example.org/#section\">§</a></span></h2>",
        "<h2>Read<span><a class=\"not-headerlink\" href=\"#section\">¶</a></span></h2>",
        "<p>Prose<span><a class=\"headerlink\" href=\"#section\">¶</a></span> and §</p>",
    ];
    let paragraph = "Some text. ".repeat(30);
    for links in [false, true] {
        for content in contents {
            let document = format!("<html><body><article>{content}<p>{paragraph}</p></article></body></html>");
            let result = common::extract(&document, |args| {
                xml_format(args);
                args.include_links = links;
            })
            .unwrap();
            let mut dom = Dom::new();
            let fragment = trafilatura::parse::fromstring(&mut dom, content).unwrap();
            let expected = dom.text_content(fragment);
            let output = xml_body(&mut dom, &result);
            assert!(dom.itertext(output).concat().contains(&expected), "{content} links={links}: {result}");
        }
    }
}

#[test]
fn heading_permalink_symbols_preserve_wrapper_whitespace() {
    let paragraph = "Some text. ".repeat(30);
    let document = format!(
        "<html><body><article><h2>Install<em> <a class=\"headerlink\" href=\"#install\">¶</a></em>ation</h2><p>{paragraph}</p></article></body></html>"
    );
    for links in [false, true] {
        let result = common::extract(&document, |args| {
            args.output_format = Format::Markdown;
            args.include_links = links;
        })
        .unwrap();
        assert!(result.starts_with("## Install ation\n"), "links={links}: {result}");
    }
}

#[test]
fn empty_element_whitespace_tail() {
    let body = "<doc><p>alpha beta gamma delta</p><span></span>\n   <p>epsilon zeta eta theta</p></doc>";
    assert_eq!(md(body, false), "alpha beta gamma delta\nepsilon zeta eta theta");
    assert!(!md(body, true).contains("\n   "));
    // inside a cell the same whitespace still separates the cell content
    let cell = "<doc><table><row><cell>alpha<span></span> <b>beta</b></cell><cell>gamma</cell></row></table></doc>";
    assert!(md(cell, true).contains("| alpha beta | gamma |"));
}

/// The first element at the end of a path of tags below `node` (`.//a/b`).
fn find_path(dom: &Dom, node: Node, path: &[&str]) -> Option<Node> {
    let (first, rest) = path.split_first()?;
    dom.descendants(node).into_iter().filter(|elem| dom.is(*elem, first)).find_map(|start| {
        let mut current = vec![start];
        for tag in rest {
            current = current
                .into_iter()
                .flat_map(|elem| dom.children(elem).to_vec())
                .filter(|elem| dom.is(*elem, tag))
                .collect();
        }
        current.first().copied()
    })
}

fn valid_tei(text: &str) -> bool {
    let mut dom = Dom::new();
    match xmlread::fromstring(&mut dom, text, false) {
        Ok(root) => trafilatura::xmlout::validate_tei(&dom, root),
        Err(_) => false,
    }
}

#[test]
fn tei() {
    let page = resource("httpbin_sample.html");
    let tei = |page: &str, set: &dyn Fn(&mut Args)| {
        common::extract(page, |args| {
            args.url = Some("mocked".to_owned());
            args.fast = true;
            args.output_format = Format::XmlTei;
            set(args);
        })
    };
    let first = tei(&page, &|args| args.tei_validation = false).unwrap();
    let second = tei(&page, &|args| args.tei_validation = true).unwrap();
    assert_eq!(first, second);
    assert!(valid_tei(&first));
    assert!(!valid_tei(&page));
    let page = resource("http_sample.html");
    for comments in [true, false] {
        let result = tei(&page, &|args| args.include_comments = comments).unwrap();
        assert!(valid_tei(&result), "comments={comments}");
    }
    let result = tei(&page, &|args| args.record_id = Some("0001".to_owned())).unwrap();
    assert!(valid_tei(&result));
    // header + metadata
    let mut dom = Dom::new();
    let root = dom.element("TEI");
    dom.set(root, "xmlns", "http://www.tei-c.org/ns/1.0");
    let header = dom.sub_element(root, "teiHeader");
    let mut document = Document { title: Some("Title".to_owned()), ..Document::default() };
    let mut write = |document: &Document| {
        let _ = trafilatura::xmlout::write_fullheader(&mut dom, header, document);
    };
    write(&document);
    document.sitename = Some("Site Name".to_owned());
    document.date = Some("2021-01-01".to_owned());
    write(&document);
    document.date = None;
    write(&document);
    document.hostname = Some("hostname".to_owned());
    write(&document);
    document.sitename = None;
    document.license = Some("CC BY-SA".to_owned());
    document.url = Some("https://test.org/".to_owned());
    document.categories = vec!["cat1".to_owned(), "cat2".to_owned()];
    write(&document);
    document.date = Some("2021-01-01".to_owned());
    write(&document);
    document.title = None;
    document.sitename = None;
    write(&document);
    let zero_tei = |page: &str| tei(page, &|args| args.config = Some(zero_config())).unwrap();
    assert!(valid_tei(&zero_tei("<html><head/><body><div><h2><p>text</p></h2></div></body></html>")));
    let extracted = zero_tei("<html><body><article><h1>title</h1><h2>subtitle</h2><p>text</p></article></body></html>");
    assert!(extracted.contains("<ab rend=\"h1\" type=\"header\">title</ab>"), "{extracted}");
    assert!(extracted.contains("<ab rend=\"h2\" type=\"header\">subtitle</ab>"));
    let extracted = zero_tei(
        "<html>
        <body><article>
            <h2><div>
              <p>content</p>
              <ul>
                <li>text1</li>
                <li>text2</li>
              </ul>
            </div></h2>
            <p>Following paragraph.</p>
        </article></body>
        </html>",
    );
    assert!(
        extracted.replace('\n', "").contains("<ab rend=\"h2\" type=\"header\">content<list rend=\"ul\"><item>text1"),
        "{extracted}"
    );

    // merge double elements; the trees libxml2 parses these pages into
    let mut dom = Dom::new();
    let tree = xml_body(
        &mut dom,
        "<html>\n        <body>\n            <p/><p>\n              <span><p>content</p></span>\n            </p>\n        </body>\n        </html>",
    );
    let tree = trafilatura::xmlout::strip_double_tags(&mut dom, tree);
    let tree = trafilatura::xmlout::remove_empty_elements(&mut dom, tree);
    let result = sanitize(&dom.to_xml(tree), false, false).unwrap().replace('\n', "");
    assert_eq!(result, "<html><body><p><span>content</span></p></body></html>");
    let tree = xml_body(
        &mut dom,
        "<html>\n        <body>\n            <div>\n                <div>\n                    <p>\n                        </p><p>text</p>\n                    <p>\n                </p></div>\n            </div>\n        </body>\n    </html>",
    );
    trafilatura::xmlout::strip_double_tags(&mut dom, tree);
    assert!(find_path(&dom, tree, &["div", "div"]).is_some());
    assert!(find_path(&dom, tree, &["p", "p"]).is_none());
    let tree = xml_body(
        &mut dom,
        "
    <html><body>
        <div>
            <p>text1<lb/>text2<p>text3</p><lb/>text4</p>
            <p>text5<p>text6</p></p>
        </div>
    </body></html>
    ",
    );
    trafilatura::xmlout::strip_double_tags(&mut dom, tree);
    assert!(find_path(&dom, tree, &["p", "p"]).is_none());
    let tree = xml_body(
        &mut dom,
        "
    <html><body>
        <div>
            <p>text1<lb/>text2<p>text3</p><lb/>text4</p>
            <p>text5<p>text6<p>text7</p></p></p>
        </div>
    </body></html>
    ",
    );
    trafilatura::xmlout::strip_double_tags(&mut dom, tree);
    assert!(find_path(&dom, tree, &["p", "p"]).is_none());
    assert!(dom.to_xml(tree).contains("text7"));
    // nested elements with the same tag not merged
    let tree = xml_body(
        &mut dom,
        "<html>\n        <body>\n            <div>\n                <p>\n                  <list>\n                    <item>\n                        <p>text</p>\n                    </item>\n                  </list>\n                </p>\n                <p>\n                    </p><table>\n                      <row>\n                        <cell>\n                          <p>text1</p>\n                         </cell>\n                      </row>\n                    </table>\n                \n                <p>\n                    <note>\n                      <p>text2</p>\n                    </note>\n                </p>\n                <p>\n                    <quote>\n                        <p>text3</p>\n                    </quote>\n                </p>\n                <p>\n                    <figure>\n                        <p>text4</p>\n                    </figure>\n                </p>\n            </div>\n        </body>\n    </html>",
    );
    trafilatura::xmlout::strip_double_tags(&mut dom, tree);
    for parent in ["item", "cell", "quote", "note", "figure"] {
        assert!(find_path(&dom, tree, &[parent, "p"]).is_some(), "{parent}");
    }
}

#[test]
fn check_tei_loose_text() {
    let cases = [
        ("text", "<p>text</p>"),
        ("<div>text1<p>text2</p></div>", "<div><p>text1 text2</p></div>"),
        ("<div>text1<head>text2</head></div>", "<div><p>text1</p><ab type=\"header\">text2</ab></div>"),
        ("<div>text1<p>text2</p></div>has to be there", "<div><p>text1 text2 has to be there</p></div>"),
        (
            "<div>text1<quote>text2</quote></div>has to be there",
            "<div><p>text1</p><quote>text2</quote><p>has to be there</p></div>",
        ),
        ("<div>text1<p>text2</p>has to be there</div>", "<div><p>text1 text2 has to be there</p></div>"),
    ];
    for (div, expected) in cases {
        let mut dom = Dom::new();
        let doc = xml_body(&mut dom, &format!("<TEI><text><body><div>{div}</div></body></text></TEI>"));
        let cleaned = trafilatura::xmlout::check_tei(&mut dom, doc, Some("fake_url"));
        let body = find(&dom, cleaned, "body").unwrap();
        let first_div = child(&dom, body, "div").unwrap();
        assert_eq!(dom.to_xml(first_div), format!("<div>{expected}</div>"), "{div}");
    }
}

fn html_tree(dom: &mut Dom, html: &str) -> Node {
    trafilatura::parse::fromstring(dom, html).unwrap()
}

fn selects(dom: &Dom, tree: Node, expression: &str) -> bool {
    !trafilatura::xpath::XPath::compiled(expression).select(dom, tree).is_empty()
}

#[test]
fn htmlprocessing() {
    use trafilatura::htmlprocessing::{
        convert_tags, handle_textnode, link_density_test_tables, process_node, prune_html, prune_unwanted_nodes,
        tree_cleaning,
    };
    use trafilatura::xmlout::{delete_element, merge_with_parent, replace_element_text, xml_to_text};
    let mut dom = Dom::new();
    assert_eq!(xml_to_text(&mut dom, None, false), "");
    let mut options = Options { tables: true, ..options() };
    let html = dom.element("html");
    let _ = tree_cleaning(&mut dom, html, &options);
    let unwanted = dom.element("unwanted");
    let _ = prune_html(&mut dom, unwanted, options.focus);
    let page = "<html><body><table><a href=\"\">Link</a></table><img src=\"test.jpg\"/><u>Underlined</u><tt>True Type</tt><sub>Text</sub><sup>Text</sup></body></html>";
    let doc = html_tree(&mut dom, page);
    options.formatting = true;
    options.images = true;
    options.links = true;
    let first_converted = convert_tags(&mut dom, doc, &options, None);
    for expression in [".//ref", ".//graphic", ".//hi[@rend=\"#t\"]", ".//table"] {
        assert!(selects(&dom, first_converted, expression), "{expression}");
    }
    // multiple images inside a link keep their order once out of the <ref>
    let multi = html_tree(
        &mut dom,
        "<html><body><a href=\"/x\"><img src=\"a.jpg\"/><img src=\"b.jpg\"/><img src=\"c.jpg\"/></a></body></html>",
    );
    let converted = convert_tags(&mut dom, multi, &options, None);
    let sources: Vec<&str> =
        dom.iter_tags(converted, &["graphic"]).into_iter().filter_map(|graphic| dom.get(graphic, "src")).collect();
    assert_eq!(sources, ["a.jpg", "b.jpg", "c.jpg"]);
    // the tree converted above, as convert_tags converts in place
    options.tables = false;
    let cleaned = tree_cleaning(&mut dom, first_converted, &options);
    assert!(selects(&dom, cleaned, ".//graphic"));
    assert!(!selects(&dom, cleaned, ".//table"));
    let page = "<html><body><article><h1>Test headline</h1><p>Test</p></article></body></html>";
    let fast_zero = |format: Format| {
        zero(page, |args| {
            args.output_format = format;
            args.fast = true;
        })
        .unwrap()
    };
    assert!(fast_zero(Format::Xml).contains("<head rend=\"h1\">Test headline</head>"));
    assert!(fast_zero(Format::XmlTei).contains("<ab rend=\"h1\" type=\"header\">Test headline</ab>"));

    // merging with the parent
    let element = dom.element("test");
    delete_element(&mut dom, element, true);
    assert_eq!(dom.to_xml(element), "<test/>");
    let element = dom.element("test");
    merge_with_parent(&mut dom, element, false);
    assert_eq!(dom.to_xml(element), "<test/>");
    for (page, expected) in [
        ("<html><body><p><span>A</span><span>B</span><span>C</span></p></body></html>", "<p>A B C</p>"),
        ("<html><body><p><span>A</span><span>B</span> tail<span>C</span></p></body></html>", "<p>A B tail C</p>"),
    ] {
        let doc = html_tree(&mut dom, page);
        for span in dom.iter_tags(doc, &["span"]) {
            merge_with_parent(&mut dom, span, false);
        }
        assert!(dom.to_xml(doc).contains(expected), "{}", dom.to_xml(doc));
    }

    // paywalls
    let page = "<html><body><main><p>1</p><p id=\"premium\">2</p><p>3</p></main></body></html>";
    for fast in [true, false] {
        assert_eq!(zero(page, |args| args.fast = fast).as_deref(), Some("1\n3"));
    }
    // fencedframe
    let page =
        "<html><body><article><p>real</p><fencedframe><p>ad</p></fencedframe><p>more</p></article></body></html>";
    for fast in [true, false] {
        assert!(!zero(page, |args| args.fast = fast).unwrap().contains("ad"));
    }
    let outer = "<html><body><fencedframe><article><h1>ad</h1><p>buy now buy now buy now buy now</p></article></fencedframe></body></html>";
    assert!(!zero(outer, |args| args.fast = false).unwrap_or_default().contains("ad"));
    assert!(common::extract(outer, |_| {}).is_none());
    // the tail of a node taken as its text
    let default_options = Options::default();
    let first_child = |dom: &mut Dom, xml: &str| {
        let parent = xml_body(dom, xml);
        dom.children(parent)[0]
    };
    let node = first_child(&mut dom, "<div><p></p>tail</div>");
    process_node(&mut dom, node, &default_options);
    assert_eq!((dom.text(node), dom.tail(node)), (Some("tail"), None));
    let node = first_child(&mut dom, "<list><item></item>text in tail</list>");
    process_node(&mut dom, node, &default_options);
    assert_eq!((dom.text(node), dom.tail(node)), (Some("text in tail"), None));
    let line_break = first_child(&mut dom, "<p><lb/>tail</p>");
    process_node(&mut dom, line_break, &default_options);
    assert_eq!((dom.text(line_break), dom.tail(line_break)), (None, Some("tail")));
    let node = first_child(&mut dom, "<div><p>some text</p>tail</div>");
    process_node(&mut dom, node, &default_options);
    assert_eq!((dom.text(node), dom.tail(node)), (Some("some text"), Some("tail")));
    let node = first_child(&mut dom, "<p><ref target='url'><hi rend='#b'>bold</hi>inner</ref>outer</p>");
    let processed = handle_textnode(&mut dom, node, &default_options, true, false).unwrap();
    assert_eq!(dom.tail(processed), Some("outer"));
    let node = first_child(&mut dom, "<p><ref target='url'>text</ref>tail</p>");
    let processed = handle_textnode(&mut dom, node, &default_options, true, false).unwrap();
    assert_eq!((dom.text(processed), dom.tail(processed)), (Some("text"), Some("tail")));
    let node = first_child(&mut dom, "<p><ref target='url'></ref>tail</p>");
    let processed = handle_textnode(&mut dom, node, &default_options, true, false).unwrap();
    assert_eq!((dom.text(processed), dom.tail(processed)), (Some("tail"), Some("")));
    let node = first_child(&mut dom, "<p><ref target='url'>text<hi rend='#b'>bold</hi></ref>tail</p>");
    let processed = handle_textnode(&mut dom, node, &default_options, true, false).unwrap();
    assert_eq!((dom.text(processed), dom.tail(processed)), (Some("text"), Some("tail")));

    // bug 807
    let node = html_tree(&mut dom, "<div><p><span>span</span> span tail</p> p tail </div>");
    assert_eq!(dom.text_content(node), "span span tail p tail ");
    let prune = [trafilatura::xpath::XPath::compiled(".//span")];
    prune_unwanted_nodes(&mut dom, node, &prune, false, 0, false);
    assert_eq!(dom.text_content(node), " span tail p tail ");

    // a text-rich table whose only links carry no text is no boilerplate
    let table =
        html_tree(&mut dom, &format!("<table><cell>{}<ref target=\"/x\"></ref></cell></table>", "word ".repeat(50)));
    assert!(!link_density_test_tables(&dom, table));
    // a short table is never removed whatever its links
    let table = html_tree(
        &mut dom,
        &format!("<table><cell>short {}</cell></table>", "<ref target=\"/x\">link</ref> ".repeat(5)),
    );
    assert!(!link_density_test_tables(&dom, table));
    // an empty <ref> gives an empty string
    let empty = dom.element("ref");
    assert_eq!(replace_element_text(&mut dom, empty, false, false), "");
    // regression #797: a code block with a tailless <lb> does not write "None"
    let code = xml_body(&mut dom, "<code>print(1)<lb/></code>");
    let code_md = replace_element_text(&mut dom, code, true, false);
    assert!(!code_md.contains("None") && code_md.contains("print(1)"));
    // handle_paragraphs: a trailing <lb> without tail goes
    let paragraph = xml_body(&mut dom, "<p>text<lb>x</lb></p>");
    let potential = ["p".to_owned(), "lb".to_owned()].into_iter().collect();
    let processed = trafilatura::main_extractor::handle_paragraphs(&mut dom, paragraph, &potential, &options).unwrap();
    assert!(dom.iter_tags(processed, &["lb"]).is_empty());
    // handle_paragraphs: the children of <hi> it does not carry are stripped with a leading space
    let formatting = Options { formatting: true, ..Options::default() };
    let paragraph = xml_body(&mut dom, "<p><hi rend=\"#b\">pre<quote>mid</quote>end</hi></p>");
    let processed =
        trafilatura::main_extractor::handle_paragraphs(&mut dom, paragraph, &catalog(), &formatting).unwrap();
    let hi = child(&dom, processed, "hi").unwrap();
    assert!(dom.text_or_empty(hi).contains("pre") && dom.text_or_empty(hi).contains(" mid"));
    let paragraph = xml_body(&mut dom, "<p><hi rend=\"#b\">start<lb/>tail</hi></p>");
    let mut potential = catalog();
    potential.insert("lb".to_owned());
    let processed =
        trafilatura::main_extractor::handle_paragraphs(&mut dom, paragraph, &potential, &formatting).unwrap();
    let hi = child(&dom, processed, "hi").unwrap();
    assert!(dom.text_or_empty(hi).contains(" tail"));
}

#[test]
fn prune_unwanted_nodes_guard() {
    for (widget_words, pruned) in [(300, false), (3, true)] {
        let mut dom = Dom::new();
        let doc = html_tree(
            &mut dom,
            &format!(
                "<html><body><div><p>real text</p><div class='widget'>{}</div></div></body></html>",
                "x ".repeat(widget_words)
            ),
        );
        let node = find(&dom, doc, "div").unwrap();
        let before = dom.text_content(doc);
        let prune = [trafilatura::xpath::XPath::compiled(".//div[@class='widget']")];
        let result = trafilatura::htmlprocessing::prune_unwanted_nodes(&mut dom, node, &prune, true, 0, false);
        assert_eq!(result, node);
        assert_eq!(dom.parent(result), find(&dom, doc, "body"));
        assert_eq!(dom.text_content(doc) != before, pruned, "{widget_words}");
    }
}

#[test]
fn extract_restored_subtree_not_extracted_twice() {
    let hidden = format!("<div style='display:none'>{}</div>", "Hidden block sentence. ".repeat(30));
    let page = format!(
        "<html><body><main id='content'><article><p>Lead paragraph of the story.</p>{hidden}</article><p>Outside paragraph one.</p></main></body></html>"
    );
    let result = zero(&page, |args| args.fast = true).unwrap();
    assert_eq!(result.matches("Lead paragraph of the story.").count(), 1);
    assert!(result.contains("Outside paragraph one."));
}

#[test]
fn readability_div_keeps_inline_link() {
    for link in [
        "<a href=\"https://example.org/plots\">three plots</a>",
        "<a href=\"https://example.org/plots\"><b>three plots</b></a>",
    ] {
        let mut dom = Dom::new();
        let tree = html_tree(
            &mut dom,
            &format!("<html><body><div>The garden team measured {link} before planting the seeds.</div></body></html>"),
        );
        trafilatura::readability::transform_misused_divs(&mut dom, tree);
        let paragraph = find_path(&dom, tree, &["body", "p"]).unwrap();
        assert_eq!(dom.text_content(paragraph), "The garden team measured three plots before planting the seeds.");
        assert_eq!(dom.get(find(&dom, paragraph, "a").unwrap(), "href"), Some("https://example.org/plots"));
        assert!(find(&dom, paragraph, "p").is_none());
    }
}

#[test]
fn readability_div_keeps_linked_blocks() {
    for block in ["div", "p", "blockquote", "article", "aside", "address"] {
        let mut dom = Dom::new();
        let tree = html_tree(
            &mut dom,
            &format!(
                "<html><body><div><a href=\"https://example.org/plots\"><{block}>Plot measurements</{block}></a></div></body></html>"
            ),
        );
        trafilatura::readability::transform_misused_divs(&mut dom, tree);
        assert!(find_path(&dom, tree, &["body", "div", "a"]).is_some(), "{block}");
    }
}

#[test]
fn readability_div_keeps_link_wrappers() {
    let contents = [
        "<a href=\"https://example.org/plots\">Plot measurements</a>",
        "<span>Garden plan</span><span><a href=\"https://example.org/plots\">Plot measurements</a></span>",
        "<span><img src='a.jpg'/></span> caption",
        "<span><picture></picture></span> caption",
    ];
    for content in contents {
        let mut dom = Dom::new();
        let tree = html_tree(&mut dom, &format!("<html><body><div>{content}</div></body></html>"));
        trafilatura::readability::transform_misused_divs(&mut dom, tree);
        assert!(find_path(&dom, tree, &["body", "div"]).is_some(), "{content}");
    }
}

#[test]
fn readability_div_tails_keep_order() {
    let mut dom = Dom::new();
    let tree = html_tree(&mut dom, "<html><body><div><p>one</p>two<p>three</p>four</div></body></html>");
    trafilatura::readability::transform_misused_divs(&mut dom, tree);
    let div = find_path(&dom, tree, &["body", "div"]).unwrap();
    let texts: Vec<Option<&str>> = dom.children(div).iter().map(|p| dom.text(*p)).collect();
    assert_eq!(texts, [Some("one"), Some("two"), Some("three"), Some("four")]);
}

fn readability_sanitized(html: &str) -> String {
    let mut dom = Dom::new();
    let tree = html_tree(&mut dom, html);
    let sanitized = trafilatura::readability::sanitize(&mut dom, tree, &Default::default());
    dom.to_xml(sanitized)
}

#[test]
fn readability_sanitize_drops_all_matches() {
    let html = "<div><h2 class=\"comment\"><span><h3 class=\"comment\">a</h3></span></h2><h3 class=\"comment\">b</h3><form>c</form><textarea>d</textarea><form>e</form>text</div>";
    assert_eq!(readability_sanitized(html), "<div>text</div>");
}

#[test]
fn readability_unlikely_candidates() {
    let mut dom = Dom::new();
    let tree = html_tree(
        &mut dom,
        "<html><body><div class=\"Sidebar\">a</div><div class=\"sidebar\">b</div><div class=\"sidebar-content\">c</div></body></html>",
    );
    trafilatura::readability::remove_unlikely_candidates(&mut dom, tree);
    let texts: Vec<Option<&str>> = dom.iter_tags(tree, &["div"]).into_iter().map(|div| dom.text(div)).collect();
    assert_eq!(texts, [Some("c")]);
}

#[test]
fn readability_scoring_edge_cases() {
    let mut dom = Dom::new();
    let paragraph = dom.element("p");
    dom.set_text(paragraph, Some("Some long enough paragraph text. ".repeat(3)));
    assert!(trafilatura::readability::score_paragraphs(&dom, paragraph).is_empty());
    let items: String = (0..101).map(|i| format!("<li>item number {i} with some words</li>")).collect();
    assert_eq!(readability_sanitized(&format!("<div><div><ul>{items}</ul></div></div>")), "<div/>");
}

#[test]
fn readability_sanitize_textless_block_between_long_neighbours() {
    for (words, kept) in [(150, true), (10, false)] {
        let text = "word ".repeat(words);
        let sanitized = readability_sanitized(&format!(
            "<article><p>{text}</p><div><img src=\"a.png\"/></div><p>{text}</p></article>"
        ));
        assert_eq!(sanitized.contains("a.png"), kept, "{words}");
    }
}

#[test]
fn extract_div_keeps_inline_link() {
    let following = " before planting the seeds. They recorded the width of each plot, checked the soil, and marked every corner with a wooden stake. The measurements will help the volunteers leave enough space between rows when they return to plant beans next week.";
    let document = format!(
        "<html><body><div>The garden team measured <a href=\"https://example.org/plots\">three plots</a>{following}</div></body></html>"
    );
    let markdown = common::extract(&document, |args| {
        args.output_format = Format::Markdown;
        args.include_links = true;
    });
    assert_eq!(markdown, Some(format!("The garden team measured [three plots](https://example.org/plots){following}")));
    let xml = common::extract(&document, |args| {
        xml_format(args);
        args.include_links = true;
    })
    .unwrap();
    let mut dom = Dom::new();
    let result = xml_body(&mut dom, &xml);
    let link = find(&dom, result, "ref").unwrap();
    let parent = dom.parent(link).unwrap();
    assert_eq!(dom.tag(parent), "p");
    assert_eq!(dom.text(parent), Some("The garden team measured "));
    assert_eq!(dom.tail(link), Some(following));
}

#[test]
fn extraction_options() {
    let page = "<html><head><meta http-equiv=\"content-language\" content=\"EN\"/></head><body><div=\"article-body\"><p>Text.<!-- comment --><?php echo \"This is a PHP processing instruction\"; ?></p></div></body></html>";
    // the python format is for bare_extraction only
    assert!(std::panic::catch_unwind(|| common::extract(page, |args| args.output_format = Format::Python)).is_err());
    assert!(common::extract(page, |args| args.config = Some(new_config())).is_none());
    assert!(zero(page, |_| {}).is_some());
    assert!(
        zero(page, |args| {
            args.only_with_metadata = false;
            xml_format(args);
        })
        .is_some()
    );
    assert!(
        zero(page, |args| {
            args.only_with_metadata = true;
            xml_format(args);
        })
        .is_none()
    );
    assert!(zero(page, |args| args.target_language = Some("de".to_owned())).is_none());
    assert!(
        zero(page, |args| {
            args.target_language = Some("de".to_owned());
            args.fast = true;
        })
        .is_none()
    );

    // readability
    let readability = |html: &str| {
        let mut dom = Dom::new();
        let tree = html_tree(&mut dom, html);
        let article = trafilatura::external::try_readability(&mut dom, tree);
        dom.to_xml(article)
    };
    let result = readability(&format!("<html><body><p>{}</p></body></html>", "Text. ".repeat(10)));
    assert!(result.len() > 10 && result.contains("Text"));
    let result = readability(&format!(
        "<html><body><div><p>{}</p><div><p>A caption that is long enough to count.</p><embed>Test</embed></div></div></body></html>",
        "Text. ".repeat(10)
    ));
    assert!(result.contains("Text") && !result.contains("Test"), "{result}");

    let page = format!(
        "<html><head/><body>{}<p>Posted on 1st Dec 2019<.</p></body></html>",
        "<p>ABC def ghi jkl.</p>".repeat(1000)
    );
    let date = |config: Config, with_metadata: bool| {
        common::bare(&page, |options| {
            *options = Options { format: Format::Python, with_metadata, ..Options::with_config(config) };
        })
        .unwrap()
        .date
    };
    assert!(date(zero_config(), true).is_some());
    assert!(date(new_config(), true).is_none());
    assert!(date(new_config(), false).is_none());
}

#[test]
fn extractor_parity() {
    // the fork checks that extract(), extract_with_metadata() and bare_extraction() build the same
    // Extractor from the same arguments: here the three take the options `Args` builds, and
    // extract_with_metadata() only turns the metadata on
    let dates =
        trafilatura::settings::DateParams { extensive_search: false, ..trafilatura::settings::DateParams::new(true) };
    let base = |args: &mut Args| {
        args.url = Some("https://example.org/page".to_owned());
        args.fast = true;
        args.include_comments = false;
        args.output_format = Format::Xml;
        args.target_language = Some("en".to_owned());
        args.include_tables = false;
        args.include_images = true;
        args.include_formatting = Some(true);
        args.include_links = true;
        args.deduplicate = true;
        args.date_extraction_params = Some(dates.clone());
    };
    let mut blacklists = Args::default();
    base(&mut blacklists);
    blacklists.favor_precision = true;
    blacklists.config = Some(zero_config());
    blacklists.only_with_metadata = true;
    blacklists.url_blacklist = ["https://example.org/blocked".to_owned()].into_iter().collect();
    blacklists.author_blacklist = ["Jane Doe".to_owned()].into_iter().collect();
    let mut settings = Args::default();
    base(&mut settings);
    settings.favor_recall = true;
    settings.config = Some(new_config());
    settings.with_metadata = true;
    for args in [blacklists, settings] {
        let built = format!("{:?}", args.options());
        assert_eq!(built, format!("{:?}", args.options()));
        assert!(args.options().with_metadata(), "the metadata is on in both cases");
        // as in the fork, extract_with_metadata() only where the metadata is not required anyway
        if !args.only_with_metadata {
            let with_metadata = Options { with_metadata: true, ..args.options() };
            assert_eq!(format!("{with_metadata:?}"), built);
        }
    }
}

#[test]
fn precision_recall() {
    let fast = |page: &str, focus: &str| {
        zero(page, |args| {
            args.fast = true;
            args.favor_precision = focus == "precision";
            args.favor_recall = focus == "recall";
        })
        .unwrap()
    };
    let page = "<html><body><p>This here is the text.</p></body></html>";
    assert!(
        zero(page, |args| {
            args.favor_precision = true;
            args.fast = true;
        })
        .is_some()
    );
    assert!(
        zero(page, |args| {
            args.favor_recall = true;
            args.fast = true;
        })
        .is_some()
    );
    let page = "<html><body><div class=\"article-body\"><div class=\"teaser-content\"><p>This here is a teaser text.</p></div><div><p>This here is the text.</p></div></body></html>";
    assert!(fast(page, "recall").contains("teaser text"));
    assert!(!fast(page, "").contains("teaser text"));
    assert!(!fast(page, "precision").contains("teaser text"));
    let page = "<html><body><article><div><p><a href=\"test.html\">1.</a><br/><a href=\"test2.html\">2.</a></p></div></article></body></html>";
    assert!(!fast(page, "recall").contains('1'));
    assert!(!fast(page, "precision").contains('1'));
    let page = "<html><body><div class=\"article-body\"><p>content</p><p class=\"link\">Test</p></div></body></html>";
    let result = fast(page, "");
    assert!(result.contains("content") && result.contains("Test"));
    let result = fast(page, "precision");
    assert!(result.contains("content") && !result.contains("Test"));
    // the cleaning would remove every paragraph and leave no text: undone in every mode
    let page = "<html><body><article><aside><p>Here is the text.</p></aside></article></body></html>";
    assert_eq!(fast(page, ""), "Here is the text.");
    assert_eq!(fast(page, "recall"), "Here is the text.");
    let page = "<html><body><div><h2>Title</h2><small>Text.</small></div></body></html>";
    assert!(!zero(page, |args| args.favor_recall = true).unwrap().is_empty());
    let page = "<html><body><div><span>Text.</span></div></body></html>";
    assert_eq!(fast(page, "precision"), "");
    assert_eq!(fast(page, "recall"), "Text.");
}

#[test]
fn url_blacklist() {
    let doc = "<html><head><link rel=\"canonical\" href=\"https://example.org/page\"/></head><body><article><p>Some real article body text here.</p></article></body></html>";
    assert!(zero(doc, |_| {}).is_some());
    assert!(
        zero(doc, |args| args.url_blacklist = ["https://example.org/page".to_owned()].into_iter().collect()).is_none()
    );
    // the given URL counts too, not only the canonical one
    assert!(
        zero(doc, |args| {
            args.url = Some("https://example.org/given".to_owned());
            args.url_blacklist = ["https://example.org/given".to_owned()].into_iter().collect();
        })
        .is_none()
    );
}

#[test]
fn url_with_options() {
    // the url argument of the fork is applied to a copy of the options: Options::for_url
    let doc = "<html><body><article><p>Some real article body text here with a <a href=\"/x\">link</a>.</p></article></body></html>";
    let options =
        Options { format: Format::Xml, links: true, with_metadata: true, ..Options::with_config(zero_config()) };
    let result = trafilatura::extract(doc, &options.for_url("https://example.org/page"), &[], None).unwrap();
    assert!(result.contains("url=\"https://example.org/page\""), "{result}");
    assert!(result.contains("target=\"https://example.org/x\""));
    // also for images
    let images = Options { format: Format::Xml, images: true, ..Options::with_config(zero_config()) };
    let with_image = doc.replace("</p>", "<img src=\"/a.png\"/></p>");
    let result = trafilatura::extract(&with_image, &images.for_url("https://example.org/page"), &[], None).unwrap();
    assert!(result.contains("src=\"https://example.org/a.png\""), "{result}");
    assert_eq!(images.url, None);
    let python = |options: &Options| {
        let options = Options { format: Format::Python, ..options.clone() };
        trafilatura::bare_extraction(doc, &options, &[]).unwrap().1.url
    };
    assert_eq!(python(&options.for_url("https://example.org/page")).as_deref(), Some("https://example.org/page"));
    assert_eq!(options.url, None);
    // the url argument takes precedence over options.url
    let mut options = options;
    options.url = Some("https://example.org/options".to_owned());
    assert_eq!(python(&options).as_deref(), Some("https://example.org/options"));
    assert_eq!(python(&options.for_url("https://example.org/page")).as_deref(), Some("https://example.org/page"));
    // the source follows the url unless the caller set it
    let custom = Options { source: Some("batch-42".to_owned()), ..Options::with_config(zero_config()) };
    let derived =
        Args { url: Some("https://example.org/old".to_owned()), config: Some(zero_config()), ..Args::default() }
            .options();
    let unset = Options::with_config(zero_config());
    let sources: Vec<Option<String>> = [
        custom.for_url("https://example.org/x"),
        unset.for_url("https://example.org/x"),
        derived.for_url("https://example.org/new"),
    ]
    .into_iter()
    .map(|options| options.source)
    .collect();
    assert_eq!(
        sources,
        [
            Some("batch-42".to_owned()),
            Some("https://example.org/x".to_owned()),
            Some("https://example.org/new".to_owned())
        ]
    );
    assert_eq!(custom.source.as_deref(), Some("batch-42"));
}

#[test]
fn recover_wild_text_default_tags() {
    let options = Options { focus: trafilatura::settings::Focus::Recall, ..options() };
    let mut dom = Dom::new();
    let tree = html_tree(
        &mut dom,
        "<body><div>some wild text outside the main frame, long enough to be recovered</div></body>",
    );
    let body = dom.element("body");
    let _ = trafilatura::main_extractor::recover_wild_text(&mut dom, tree, body, &options, None, &[]);
}

#[test]
fn recover_wild_text_unwrapped_span() {
    // the text of a span the main pass unwrapped is recovered unless the main pass took it
    let sentence = "A numbered entry kept in a span, long enough to be a sentence of its own.";
    for taken in [false, true] {
        let mut dom = Dom::new();
        let page =
            html_tree(&mut dom, &format!("<body><div><p>Short intro.</p><p><span>{sentence}</span></p></div></body>"));
        let backup = dom.deep_copy(page);
        let order = dom.iter(page);
        // the main pass's pruning unwraps spans, their text goes to the paragraph
        dom.strip_tags(page, |tag| tag == "span");
        if taken {
            let second = dom.iter_tags(page, &["p"])[1];
            dom.set_text(second, None);
        }
        let pairs: Vec<(Node, Node)> = order.into_iter().zip(dom.iter(backup)).collect();
        let body = dom.element("body");
        let result = trafilatura::main_extractor::recover_wild_text(&mut dom, backup, body, &options(), None, &pairs);
        assert_eq!(dom.itertext(result).concat().matches(sentence).count(), usize::from(!taken), "taken: {taken}");
    }
}

#[test]
fn recover_wild_text_moved_out_again() {
    // an element moved into the output and deleted there again, like a trailing title, was not taken
    let sentence = "A paragraph the main pass moved into the output and deleted there again.";
    let mut dom = Dom::new();
    let page = html_tree(&mut dom, &format!("<body><div><p>Short intro.</p><p>{sentence}</p></div></body>"));
    let backup = dom.deep_copy(page);
    let order = dom.iter(page);
    let body = dom.element("body");
    let moved = dom.iter_tags(page, &["p"])[1];
    dom.append(body, moved);
    dom.remove(moved);
    let pairs: Vec<(Node, Node)> = order.into_iter().zip(dom.iter(backup)).collect();
    let result = trafilatura::main_extractor::recover_wild_text(&mut dom, backup, body, &options(), None, &pairs);
    assert_eq!(dom.itertext(result).concat().matches(sentence).count(), 1);
}

#[test]
fn recover_wild_text_list_after_colon() {
    let intro = "The personal information we collect about you may be used to:";
    let items: String = ["provide services as requested", "conduct data analysis"]
        .iter()
        .map(|text| format!("<item><span>{text}</span></item>"))
        .collect();
    let other = "<list><item>Home</item><item>Contact</item></list>";
    let page =
        format!("<body><div><p>{intro}</p><list>{items}</list><p>Unrelated closing paragraph.</p>{other}</div></body>");
    let recovered = |options: &Options| {
        let mut dom = Dom::new();
        let tree = html_tree(&mut dom, &page);
        let body = dom.element("body");
        let result = trafilatura::main_extractor::recover_wild_text(&mut dom, tree, body, options, None, &[]);
        dom.itertext(result).concat()
    };
    let text = recovered(&options());
    assert!(text.contains(intro) && text.contains("conduct data analysis"), "{text}");
    // a list without such an introduction is still left out
    assert!(!text.contains("Contact"));
    // precision mode is unchanged
    let precision = Options { focus: trafilatura::settings::Focus::Precision, ..options() };
    assert!(!recovered(&precision).contains("conduct data analysis"));
    // the rest of the text is short: the recovered list counts toward the rescue lengths
    let mut dom = Dom::new();
    let tree = html_tree(&mut dom, &page);
    let (_, text) = trafilatura::main_extractor::extract_content(&mut dom, tree, &options());
    assert!(text.contains(intro) && text.contains("conduct data analysis"));
    // the rest is long enough on its own: the list is left out of the length that gates the rescues
    let closing = format!("Unrelated closing paragraph. {}", "Some more words here. ".repeat(12));
    let long_page = page.replace("Unrelated closing paragraph.", &closing);
    let mut dom = Dom::new();
    let tree = html_tree(&mut dom, &long_page);
    let (body, text) = trafilatura::main_extractor::extract_content(&mut dom, tree, &options());
    assert!(dom.itertext(body).concat().contains("conduct data analysis"));
    assert!(text.contains(intro) && !text.contains("conduct data analysis"));
    // once the cascade has chosen, the list is counted and the marker is gone
    for doc in [&page, &long_page] {
        let result = zero(doc, xml_format).unwrap();
        assert!(result.contains("conduct data analysis") && !result.contains("deferred"));
    }
}

#[test]
fn link_density_tables_threshold() {
    let medium = format!("<ref target=\"/x\">{}</ref>", "x".repeat(250));
    let big = format!("<ref target=\"/x\">{}</ref>", "x".repeat(600));
    let straddle = format!("<ref target=\"/x\">{}</ref>", "x".repeat(360));
    let cases = [
        // medium table (<1000 chars): 80% link threshold
        (format!("<table><cell>{}{medium}</cell></table>", "y".repeat(50)), true),
        (format!("<table><cell>{}{medium}</cell></table>", "y".repeat(200)), false),
        // straddle table (500-999 chars): 60% links, kept by the 0.8 threshold
        (format!("<table><cell>{}{straddle}</cell></table>", "y".repeat(240)), false),
        // large table (>=1000 chars): 50% link threshold
        (format!("<table><cell>{}{big}</cell></table>", "y".repeat(400)), true),
        (format!("<table><cell>{}{big}</cell></table>", "y".repeat(600)), false),
    ];
    for (html, expected) in cases {
        let mut dom = Dom::new();
        let table = html_tree(&mut dom, &html);
        assert_eq!(trafilatura::htmlprocessing::link_density_test_tables(&dom, table), expected, "{}", html.len());
    }
}

#[test]
fn link_density_tables_textless_links_kept() {
    let mut dom = Dom::new();
    let table = html_tree(
        &mut dom,
        &format!(
            "<table><cell>{}<ref target=\"/x\"><graphic src=\"/i.png\"/></ref></cell></table>",
            "data ".repeat(50)
        ),
    );
    assert!(!trafilatura::htmlprocessing::link_density_test_tables(&dom, table));
}

#[test]
fn link_density_verdicts() {
    let headlines: String = (0..20)
        .map(|i| format!("<ref target=\"/n{i}\">Latest news headline number {i} about some topic today</ref> "))
        .collect();
    let listing: String =
        (0..14).map(|i| format!("<p><ref target=\"/d{i}.pdf\">Instruktionsbok MC 258 part {i}</ref></p>")).collect();
    let card = "Align: a widget that aligns its child within itself and optionally sizes itself based on the child's given size";
    let cases = [
        // 100 to 150 chars of recommendation links (mixed.de): the length limit stays at 100
        (
            (0..3)
                .map(|i| format!("<ref target=\"/p{i}\">Recommended product number {i}: a nice gadget</ref> "))
                .collect::<String>(),
            true,
            false,
        ),
        // a big "latest news" sidebar, above limitlen
        (headlines.clone(), false, true),
        // one long link per catalog card (avg link text >= 100 chars) is content
        ((0..8).map(|i| format!("<ref target=\"/w{i}\">{card}</ref> ")).collect::<String>(), false, false),
        // a document listing, one short link per paragraph
        (listing.clone(), false, false),
        // a farm wrapped in a single paragraph buys no exemption
        (format!("<p>{headlines}</p>"), false, true),
        // the exemption is all-or-nothing: one paragraph with two links makes it a farm again
        (
            format!(
                "{listing}<p><ref target=\"/a\">Also see this page</ref> <ref target=\"/b\">and this other one</ref></p>"
            ),
            false,
            true,
        ),
    ];
    for (items, short, expected) in cases {
        let mut dom = Dom::new();
        let body = html_tree(&mut dom, &format!("<body><div>{items}</div><p>real article sibling here</p></body>"));
        let element = dom.children(body)[0];
        let length = trim(&dom.text_content(element)).chars().count();
        assert!(if short { 100 < length && length < 150 } else { length > 300 }, "{length}");
        assert_eq!(trafilatura::htmlprocessing::link_density_test(&dom, element, false).0, expected, "{items}");
    }
}

#[test]
fn delete_by_link_density_backtracking() {
    let page = "<html><body><div><p>Some intro text</p><p>More words</p><ref>A link text</ref></div></body></html>";
    for (backtracking, kept) in [(false, true), (true, false)] {
        let mut dom = Dom::new();
        let tree = html_tree(&mut dom, page);
        let result = trafilatura::htmlprocessing::delete_by_link_density(&mut dom, tree, "div", backtracking, false);
        assert_eq!(find(&dom, result, "div").is_some(), kept, "backtracking={backtracking}");
    }
}

const FOOTNOTE_LIST: &str = "<list><item><p>The corpus used here excludes paywalled pages, so the results say nothing about extraction behind login walls.<ref target=\"#fnref1\">↩</ref></p></item><item><p>In one case the footnote contained the only statement of the sample size, which the headline result depended on.<ref target=\"#fnref2\">↩</ref></p></item></list>";
const MENU_LIST: &str = "<list><item><ref target=\"/\">Home</ref></item><item><ref target=\"/archive\">Archive</ref></item><item><ref target=\"/about\">About</ref></item><item><ref target=\"/rss\">RSS feed</ref></item></list>";

#[test]
fn link_density_footnote_list_kept() {
    let mut dom = Dom::new();
    let element = html_tree(&mut dom, FOOTNOTE_LIST);
    assert_eq!(dom.tag(element), "list");
    assert!(!trafilatura::htmlprocessing::link_density_test(&dom, element, false).0);
}

#[test]
fn link_density_menu_list_pruned() {
    let mut dom = Dom::new();
    let element = html_tree(&mut dom, MENU_LIST);
    assert_eq!(dom.tag(element), "list");
    assert!(trafilatura::htmlprocessing::link_density_test(&dom, element, false).0);
}

const FOOTNOTE_DOC: &str = r##"<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><title>On Measuring Extraction Quality</title></head>
<body><main><article>
<h1>On Measuring Extraction Quality</h1>
<p>Benchmarks of web-text extraction usually report precision and recall against
hand-labelled corpora, and the headline numbers look reassuring. The catch is that
the errors are not distributed evenly across the page: boilerplate is easy to spot,
while short, dense passages at the end of an article are easy to lose.<a href="#fn1" class="footnote-ref" id="fnref1" role="doc-noteref"><sup>1</sup></a></p>
<p>A second effect is less often discussed. When an author qualifies a claim, the
qualification frequently lives in a footnote rather than in the main text, because
the main text has to stay readable. Losing the footnote therefore does not merely
lose information; it changes what the article asserts.<a href="#fn2" class="footnote-ref" id="fnref2" role="doc-noteref"><sup>2</sup></a></p>
<p>We measured the effect on a small corpus of essays and documentation pages.
The full method is described in the appendix, but the summary is simple: check
the end of the document, not just the beginning, before trusting an extraction.</p>
<section id="footnotes" class="footnotes footnotes-end-of-document" role="doc-endnotes">
<hr>
<ol>
<li id="fn1"><p>The corpus used here excludes paywalled pages, so the results say
nothing about extraction behind login walls.<a href="#fnref1" class="footnote-backref" role="doc-backlink">↩︎</a></p></li>
<li id="fn2"><p>In one case the footnote contained the only statement of the
sample size, which the headline result depended on.<a href="#fnref2" class="footnote-backref" role="doc-backlink">↩︎</a></p></li>
</ol>
</section>
</article></main></body></html>"##;

#[test]
fn extract_keeps_pandoc_footnotes() {
    let out = common::extract(FOOTNOTE_DOC, |args| args.url = Some("https://example.org/essay".to_owned()))
        .unwrap_or_default();
    assert!(out.contains("Benchmarks of web-text extraction"));
    assert!(out.contains("excludes paywalled pages"));
    assert!(out.contains("only statement of the sample size"), "{out}");
}

/// Whether any of the expressions selects a `<tag attrs>` wrapping a paragraph.
fn xpath_hits(xpaths: &[trafilatura::xpath::XPath], attrs: &str, tag: &str) -> bool {
    let mut dom = Dom::new();
    let root = xml_body(&mut dom, &format!("<html><body><{tag} {attrs}><p>content</p></{tag}></body></html>"));
    xpaths.iter().any(|expression| !expression.select(&dom, root).is_empty())
}

#[test]
fn overall_discard_legacy_tokens() {
    let discard = &trafilatura::xpaths::OVERALL_DISCARD_XPATH;
    for class in ["yin", "zlylin", "mol-factbox"] {
        assert!(xpath_hits(discard, &format!("class=\"{class}\""), "div"), "{class}");
    }
    assert!(!xpath_hits(discard, "class=\"xg1\"", "div"));
    // 'yin' only where a word starts, not inside e.g. TYPO3's tx-countryinformation
    assert!(xpath_hits(discard, "class=\"box yin-box\"", "div"));
    for class in ["tx-countryinformation", "everything"] {
        assert!(!xpath_hits(discard, &format!("class=\"{class}\""), "div"), "{class}");
    }
    // players, "now playing" widgets and print bars that the substring used to catch
    for class in ["video-js vjs-default-skin", "now-playing", "Now_Playing", "NowPlaying", "tupian_dayin"] {
        assert!(xpath_hits(discard, &format!("class=\"{class}\""), "div"), "{class}");
    }
}

#[test]
fn overall_discard_attribute_rules() {
    // the discard rules keep their XPath semantics: @id|@class and @id|@style test only the
    // attribute written first, @role is matched after translate(@role, 'N', 'n'), and the
    // boilerplate rule only applies to div, p, section, span etc.
    let discard = &trafilatura::xpaths::OVERALL_DISCARD_XPATH;
    let discarded = |attrs: &str, tag: &str| xpath_hits(discard, attrs, tag);
    assert!(discarded("class=\"reply-box\" id=\"x\"", "div"));
    assert!(!discarded("id=\"x\" class=\"reply-box\"", "div"));
    assert!(discarded("id=\"hidden-box\" style=\"color:red\"", "div"));
    assert!(!discarded("style=\"color:red\" id=\"hidden-box\"", "div"));
    assert!(discarded("style=\"display: none\"", "div"));
    assert!(discarded("aria-hidden=\"true\"", "div"));
    assert!(discarded("role=\"mainNav\"", "div"));
    assert!(!discarded("role=\"mainNav\"", "article"));
    assert!(discarded("class=\"sidebar\"", "section"));
    assert!(!discarded("class=\"sidebar\"", "article"));
    let mut dom = Dom::new();
    let root = xml_body(&mut dom, "<html><body><!-- c --><?pi x?><div class='footer'><p>t</p></div></body></html>");
    let classes: Vec<String> = discard
        .iter()
        .flat_map(|expression| expression.select(&dom, root))
        .map(|elem| dom.get_or_empty(elem, "class").to_owned())
        .collect();
    assert_eq!(classes, ["footer"]);
}

#[test]
fn min_output_size_with_comments() {
    // a document is discarded only if both its text and its comments are below their minimum
    let page = "<html><body><article><p>Short main text.</p></article>\
                <div id=\"comments\"><p>A reader comment that is long enough to count as comments text.</p></div>\
                </body></html>";
    for (include_comments, min_comm_size, kept) in [(true, "1", true), (false, "1", false), (true, "1000", false)] {
        let mut config = Config::default();
        config.set("MIN_OUTPUT_SIZE", "100");
        config.set("MIN_OUTPUT_COMM_SIZE", min_comm_size);
        let result = common::extract(page, |args| {
            args.include_comments = include_comments;
            args.config = Some(config);
        });
        assert_eq!(result.is_some(), kept, "{include_comments} {min_comm_size}");
    }
}

#[test]
fn overall_discard_matches_both_attributes() {
    let discard = &trafilatura::xpaths::OVERALL_DISCARD_XPATH;
    assert!(xpath_hits(discard, "class=\"x\" id=\"author-box\"", "div"));
    assert!(xpath_hits(discard, "id=\"x\" class=\"sidebar\"", "div"));
    assert!(!xpath_hits(discard, "class=\"hidden-x\" id=\"cookieBanner\"", "div"));
}

#[test]
fn xpath_alt_rejects_empty_group() {
    assert_eq!(trafilatura::xpaths::alt(&["a", "b"]), "a|b");
    assert!(std::panic::catch_unwind(|| trafilatura::xpaths::alt(&[])).is_err());
}

#[test]
fn precision_discard_link_token_only() {
    let discard = &trafilatura::xpaths::PRECISION_DISCARD_XPATH;
    assert!(xpath_hits(discard, "class=\"link\"", "div"));
    assert!(xpath_hits(discard, "class=\"nav link\"", "div"));
    assert!(!xpath_hits(discard, "class=\"article-permalink\"", "div"));
    assert!(!xpath_hits(discard, "class=\"headline-link\"", "div"));
    assert!(!xpath_hits(discard, "class=\"featured-link--wrap\"", "div"));
    assert!(xpath_hits(discard, "class=\"article-bottom\"", "div"));
    assert!(xpath_hits(discard, "class=\"site-header\"", "header"));
}

#[test]
fn precision_discard_bottom_token_boundary() {
    let discard = &trafilatura::xpaths::PRECISION_DISCARD_XPATH;
    for attrs in [
        "class=\"bottom\"",
        "class=\"article-bottom\"",
        "class=\"bottom-bar\"",
        "id=\"bottom\"",
        "class=\"wrapper bottom\"",
    ] {
        assert!(xpath_hits(discard, attrs, "div"), "{attrs}");
    }
    for attrs in [
        "class=\"Padding-bottom-lg-30\"",
        "class=\"col-8 Padding-bottom-lg-30 floatL\"",
        "class=\"border-bottom-0\"",
        "class=\"mb-bottom-3\"",
    ] {
        assert!(!xpath_hits(discard, attrs, "div"), "{attrs}");
    }
}

#[test]
fn template_content_dropped() {
    let article = format!("<p>{}</p>", "This is the actual article body with enough text to be extracted. ".repeat(4));
    let options = Options::with_config(zero_config());
    let page = format!(
        "<html><body><div>{article}<template><p>Hidden template row</p></template>tail text<div><template shadowrootmode=\"open\"><p>Shadow root text</p></template></div></div></body></html>"
    );
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, &page).unwrap();
    let cleaned = trafilatura::htmlprocessing::tree_cleaning(&mut dom, tree, &options);
    let text = dom.text_content(cleaned);
    assert!(!text.contains("Hidden template row"));
    assert!(text.contains("tail text"));
    assert!(text.contains("Shadow root text"));
    assert!(!zero(&page, |_| {}).unwrap().contains("Hidden template row"));
}

#[test]
fn wrapper_form_kept() {
    let article = format!("<p>{}</p>", "This is the actual article body with enough text to be extracted. ".repeat(4));
    let options = Options::with_config(zero_config());
    let cleaned_text = |page: &str| {
        let mut dom = Dom::new();
        let tree = load_html(&mut dom, page).unwrap();
        let cleaned = trafilatura::htmlprocessing::tree_cleaning(&mut dom, tree, &options);
        (dom.text_content(cleaned), dom.iter_tags(cleaned, &["form"]).len())
    };
    // the wrapper form survives cleaning, demoted
    let wrapped =
        format!("<html><body><form method=\"post\" id=\"aspnetForm\"><div>{article}</div></form></body></html>");
    let (text, forms) = cleaned_text(&wrapped);
    assert!(text.contains("the actual article body"));
    assert_eq!(forms, 0);
    assert!(zero(&wrapped, |_| {}).unwrap().contains("the actual article body"));
    // a search/newsletter widget alongside real content is still removed outright
    let with_widget = format!(
        "<html><body><div>{article}</div><form><p>Search this site</p><input type=\"text\"/></form></body></html>"
    );
    let (text, _) = cleaned_text(&with_widget);
    assert!(text.contains("the actual article body"));
    assert!(!text.contains("Search this site"));
    // the fork's MANUALLY_CLEANED list can be changed by its users at run time; the port's
    // settings are constants, so that part has no equivalent
}

#[test]
fn no_duplicate_paragraph_from_lb_tail() {
    let page = "<html><body><article><div>First paragraph of the article, long enough to be kept by the extractor.<br/>        <div class=\"advert\">        </div>        <br/>Second paragraph of the article, also long enough to be kept here.</div></article></body></html>";
    let result = zero(page, |_| {}).unwrap();
    assert_eq!(result.matches("Second paragraph of the article").count(), 1);
    assert!(result.contains("First paragraph of the article"));
    // no blank, space-filled lines from the pruned block's indentation
    assert!(!result.split('\n').any(|line| !line.is_empty() && line.chars().all(char::is_whitespace)), "{result:?}");
}

#[test]
fn lb_only_subtree_stays_one_paragraph() {
    let page = "<html><body><div class=\"entry-content\"><br/>First line of text long enough to be kept by the extractor here.<br/>Second line of text long enough to be kept by the extractor here.</div></body></html>";
    let result = zero(page, xml_format).unwrap();
    assert_eq!(result.matches("<p>").count(), 1, "{result}");
    assert_eq!(result.matches("<lb/>").count(), 2);
}

#[test]
fn extract_deep_tree() {
    // a deeply nested page: read down to 256 open elements, as libxml2 reads it (the fork gives
    // "root text"), without recursion running out of stack
    let page = format!(
        "<html><body><p>root text</p>{}Deep text long enough to be kept by the extractor, appearing at the very bottom.{}</body></html>",
        "<div>".repeat(3000),
        "</div>".repeat(3000)
    );
    let result = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || zero(&page, |_| {}))
        .unwrap()
        .join()
        .unwrap()
        .unwrap();
    assert_eq!(result, "root text");
}

#[test]
fn extract_with_prune_expression() {
    // the fork checks that a caller's tree comes back unchanged; the port reads text, which it
    // never changes, and applies the caller's prune expression to its own tree
    let page = "<html><body><p>First paragraph.</p><p>Second paragraph.</p></body></html>";
    let result = zero(page, |args| args.prune_xpath = vec!["//p[1]".to_owned()]).unwrap();
    assert!(!result.contains("First paragraph"));
}

#[test]
fn text_after_block_is_kept() {
    let blocks = [
        "<ul><li>Improve the tram network</li><li>Expand the bicycle lanes</li></ul>",
        "<table><tr><td>Budget</td><td>40</td></tr><tr><td>Staff</td><td>12</td></tr></table>",
        "<blockquote><p>We will deliver the plan on time and on budget.</p></blockquote>",
        "<pre>total = sum(values)</pre>",
    ];
    for block in blocks {
        let page = format!(
            "<html><body><article><h1>Headline</h1><p>{}</p>{block}These totals include every department that submitted figures in time.<p>{}</p></article></body></html>",
            "The committee reviewed the proposal over several sessions. ".repeat(4),
            "The findings were published together with the underlying data. ".repeat(4)
        );
        let result = zero(&page, |_| {}).unwrap();
        assert_eq!(result.matches("These totals include every department").count(), 1, "{block}: {result}");
    }
}

#[test]
fn text_after_inline_code_not_duplicated() {
    let page = format!(
        "<html><body><article><p>{}</p><div>Tool events such as <code>PreToolUse</code> and <code>PostToolUse</code> fire the same hooks.</div><p>{}</p></article></body></html>",
        "The committee reviewed the proposal over several sessions. ".repeat(4),
        "The findings were published together with the underlying data. ".repeat(4)
    );
    let result = zero(&page, |_| {}).unwrap();
    assert!(result.contains("PreToolUse and PostToolUse fire the same hooks."), "{result}");
    assert_eq!(result.matches("fire the same hooks").count(), 1);
}

#[test]
fn body_xpath_fulltext_class() {
    let body = &trafilatura::xpaths::BODY_XPATH;
    for class in ["fulltext", "FullText", "fullText", "FULLTEXT", "article-fulltext"] {
        assert!(xpath_hits(body, &format!("class=\"{class}\""), "div"), "{class}");
    }
    // #780's reported false positive: still matches (documented, not fixed)
    assert!(xpath_hits(body, "class=\"FulltextWrapper\"", "div"));
}

#[test]
fn basic_cleaning_cookie_banner_scope() {
    let content = format!("<p>{}</p>", "Real article text about a subject. ".repeat(5));
    let banners = "<div id='onetrust-consent-sdk'><p>By clicking Accept you agree we can store cookies.</p></div><div class='cookie-notice-container'><p>We use cookies to improve our service.</p></div>";
    let doc = format!(
        "<html><body class='single-post cookies-not-set'><div class='cookie-recipe-content'>{content}</div>{banners}</body></html>"
    );
    let (_, _, text, _) = trafilatura::baseline(&doc);
    assert!(text.contains("Real article text"));
    assert!(!text.contains("cookies"));
    let page_measure = trafilatura::html2txt(&doc, true);
    assert!(page_measure.contains("Real article text"));
    assert!(!page_measure.contains("cookies"));
}

#[test]
fn cell_context_follows_real_ancestry() {
    let mut dom = Dom::new();
    let tree = xml_body(&mut dom, "<body><table><row><cell><p>inside</p></cell></row></table><p>outside</p></body>");
    assert_eq!(trafilatura::xmlout::xml_to_text(&mut dom, Some(tree), true), "| inside | \n\noutside\n");
    assert_eq!(trafilatura::xmlout::xml_to_text(&mut dom, Some(tree), false), "| inside | \noutside");
}

#[test]
fn table_colspan_content() {
    let base = "<tr><td>a</td><td>b</td><td>c</td></tr>";
    let row = "<tr><td>a</td><td colspan='2'><p>b</p><p>c</p></td></tr>";
    for (rows, expected) in
        [(1, "| a | b | c | \n| a | b c |  |"), (2, "| a | b | c | \n| a | b c |  | \n| a | b c |  |")]
    {
        let page = format!("<html><body><article><table>{base}{}</table></article></body></html>", row.repeat(rows));
        let result = zero(&page, |args| {
            args.fast = true;
            args.output_format = Format::Txt;
            args.include_tables = true;
        });
        assert_eq!(result.as_deref(), Some(expected), "{rows}");
    }
}

#[test]
fn handle_table_structures() {
    // the trees libxml2 parses these tables into, which it keeps as written
    let cases: &[(&str, bool, &str)] = &[
        (
            "<table><!-- c1 --><tr><td>cell text<!-- c2 --></td></tr></table>",
            false,
            "<row><cell>cell text</cell></row>",
        ),
        ("<table><tr><!-- ignored --><td>visible</td></tr></table>", false, "<row><cell>visible</cell></row>"),
        (
            "<table><tr><td>cell1</td><td>cell2</td></tr><tr><td>cell3</td><td>cell4</td></tr></table>",
            false,
            "<row><cell>cell1</cell><cell>cell2</cell></row><row><cell>cell3</cell><cell>cell4</cell></row>",
        ),
        (
            "<table><tr><td><p>text</p><p>more text</p></td></tr></table>",
            false,
            "<row><cell><p>text</p><p>more text</p></cell></row>",
        ),
        (
            "<table><tr><td>text<lb/><p>more text</p></td></tr></table>",
            false,
            "<row><cell>text<p>more text</p></cell></row>",
        ),
        (
            "<table><tr><td><ref target=\"test\">link</ref></td></tr></table>",
            false,
            "<row><cell><ref target=\"test\">link</ref></cell></row>",
        ),
        (
            "<table><tr><th>Month</th><th>Days</th></tr><tr><td>January</td><td>31</td></tr></table>",
            false,
            "<row><cell role=\"head\">Month</cell><cell role=\"head\">Days</cell></row><row><cell>January</cell><cell>31</cell></row>",
        ),
        (
            "<table><tr><th>Name</th><th colspan=\"2\">Phone</th></tr><tr><td>J</td><td>p1</td><td>p2</td></tr></table>",
            false,
            "<row><cell role=\"head\">Name</cell><cell role=\"head\">Phone</cell><cell role=\"head\"/></row><row><cell>J</cell><cell>p1</cell><cell>p2</cell></row>",
        ),
        (
            "<table><tr><td><hi>highlighted text</hi></td></tr></table>",
            false,
            "<row><cell><hi>highlighted text</hi></cell></row>",
        ),
        (
            "<table><tr><td>\n<table><tr><td>1</td></tr></table>\n</td></tr></table>",
            false,
            "<row><cell>\n</cell></row>",
        ),
        (
            "<table><tr><td>\n<table><tr><td>1</td></tr></table>\n</td><td>text1</td></tr><tr><td>text2</td></tr></table>",
            false,
            "<row><cell>\n</cell><cell>text1</cell></row><row><cell>text2</cell><cell/></row>",
        ),
        (
            "<table><tr><td>A</td></tr><tr><td><table><tr><td>inner</td></tr></table></td></tr><tr><td>AFTER</td></tr></table>",
            false,
            "<row><cell>A</cell></row><row><cell>AFTER</cell></row>",
        ),
        (
            "<table><tr><td>before<table><tr><td>i</td></tr></table>after</td></tr></table>",
            false,
            "<row><cell>before after</cell></row>",
        ),
        (
            "<table><tr><td><del>struck</del><table><tr><td>i</td></tr></table>after</td></tr></table>",
            false,
            "<row><cell><del>struck</del> after</cell></row>",
        ),
        (
            "<table><tr><td><p>a list</p><list><item>one</item></list></td></tr></table>",
            false,
            "<row><cell><p>a list</p></cell></row>",
        ),
        (
            "<table><tr><td><p>a list</p><list><item>one</item></list></td></tr></table>",
            true,
            "<row><cell><p>a list</p><list><item>one</item></list></cell></row>",
        ),
        (
            "<table><td>cell1</td><tr><td>cell2</td></tr></table>",
            false,
            "<row><cell>cell1</cell></row><row><cell>cell2</cell></row>",
        ),
        (
            "<table><tr><td>a</td></tr><td>b</td><tr><td>c</td></tr></table>",
            false,
            "<row><cell>a</cell><cell>b</cell></row><row><cell>c</cell></row>",
        ),
        ("<table><tr><p>text</p></tr><tr><td>cell</td></tr></table>", false, "<row><cell>cell</cell></row>"),
        ("<table><td>a</td><td>b</td></table>", false, "<row><cell>a</cell><cell>b</cell></row>"),
        (
            "<table><tr><td><div><td>inner</td></div></td></tr></table>",
            false,
            "<row><cell><cell>inner</cell></cell></row>",
        ),
        (
            "<table><colgroup><col style=\"width:50%\"/><col style=\"width:50%\"/></colgroup><tr><td>a</td><td>b</td></tr></table>",
            false,
            "<row><cell>a</cell><cell>b</cell></row>",
        ),
        (
            "<table><col span=\"2\"/><tr><td>x</td><td>y</td></tr></table>",
            false,
            "<row><cell>x</cell><cell>y</cell></row>",
        ),
        (
            "<table><col/><td>orphan</td><tr><td>normal</td></tr></table>",
            false,
            "<row><cell>orphan</cell></row><row><cell>normal</cell></row>",
        ),
        ("<table><caption>  </caption><tr><td>x</td></tr></table>", false, "<row><cell>x</cell></row>"),
    ];
    for (table, recall, expected) in cases {
        let mut dom = Dom::new();
        let tree = xml_body(&mut dom, table);
        let options =
            if *recall { Options { focus: trafilatura::settings::Focus::Recall, ..options() } } else { options() };
        let result = trafilatura::main_extractor::handle_table(&mut dom, tree, &catalog(), &options).unwrap();
        assert_eq!(dom.to_xml(result), format!("<table>{expected}</table>"), "{table}");
    }
}

#[test]
fn table_processing() {
    let page = "<html>
              <body><article>
                <table>
                  <tbody>
                    <tr>
                      <td>
                        <small>text<br></small>
                        <h4>more_text</h4>
                      </td>
                      <td><a href='link'>linktext</a></td>
                    </tr>
                  </tbody>
                </table>
              </article></body>
            </html>";
    let processed = zero(page, |args| {
        args.fast = true;
        xml_format(args);
        args.include_links = true;
    })
    .unwrap();
    let result = processed.replace(['\n', ' '], "");
    assert!(
        result.contains("<table><row><cell>text<headrend=\"h4\">more_text</head></cell><cell><reftarget=\"link\">linktext</ref></cell></row></table>"),
        "{result}"
    );
    // a multi-row table with <a> in every cell keeps all rows and link text (#794)
    let page = "<html><body><article>
        <p>Enough intro text to satisfy trafilatura's minimum extraction length requirements for this test.</p>
        <table>
            <tr><th>Key</th><th>Value</th></tr>
            <tr><td><a href=\"/k1\">Coord</a>:</td><td><a href=\"/v1\">48 N</a></td></tr>
            <tr><td><a href=\"/k2\">State</a>:</td><td><a href=\"/v2\">BW</a></td></tr>
            <tr><td><a href=\"/k3\">Region</a>:</td><td><a href=\"/v3\">Stuttgart</a></td></tr>
        </table>
    </article></body></html>";
    let markdown = zero(page, |args| {
        args.output_format = Format::Markdown;
        args.include_tables = true;
        args.include_links = true;
    })
    .unwrap();
    for (key, href, value) in [("Coord", "/k1", "48 N"), ("State", "/k2", "BW"), ("Region", "/k3", "Stuttgart")] {
        assert!(markdown.contains(&format!("[{key}]({href})")) && markdown.contains(value), "{markdown}");
    }
    // tables with nested elements
    let page = "<html><body><article>
<table>
<tr><td><b>Present Tense</b></td>
<td>I buy</td>
<td>you buy</td>
<td>he/she/it buys</td>
<td>we buy</td>
<td>you buy</td>
<td>they buy</td>
</tr>
    </table></article></body></html>";
    let result = zero(page, |args| {
        args.fast = true;
        xml_format(args);
        args.include_formatting = Some(true);
    })
    .unwrap();
    assert!(
        result.contains(
            "<row>
        <cell>
          <hi rend=\"#b\">Present Tense</hi>
        </cell>
        <cell>I buy</cell>
        <cell>you buy</cell>
        <cell>he/she/it buys</cell>
        <cell>we buy</cell>
        <cell>you buy</cell>
        <cell>they buy</cell>
      </row>"
        ),
        "{result}"
    );
    let txt = zero(page, |args| {
        args.fast = true;
        args.output_format = Format::Txt;
    })
    .unwrap();
    assert!(txt.starts_with("| Present Tense | I buy | you buy |"), "{txt}");
    let xml_table = |table: &str, links: bool| {
        extract_doc(table, false, |args| {
            args.fast = true;
            xml_format(args);
            args.include_tables = true;
            args.include_links = links;
        })
        .unwrap_or_default()
    };
    // table with links
    let table = format!("<table><tr><td><a href=\"test.html\">{}</a></td></tr></table>", "ABCD".repeat(100));
    assert!(!xml_table(&table, true).contains("ABCD"));
    // malformed source: <th> and an inner <table> as siblings make two flat tables
    let result = xml_table("<table><th>1</th><table><tr><td>2</td></tr></table></table>", false);
    assert!(result.contains("<cell role=\"head\">1</cell>") && result.contains("<cell>2</cell>"), "{result}");
    // table nested in figure (#301)
    let result = xml_table("<figure><table><th>1</th><tr><td>2</td></tr></table></figure>", false);
    assert!(result.contains('1') && result.contains('2'));
    // table headers in non-XML formats
    let txt = |table: &str| table_txt(table).unwrap_or_default();
    assert!(
        txt("<table><tr><th>head 1</th><th>head 2</th></tr><tr><td>1</td><td>2</td></tr></table>")
            .contains("|---|---|")
    );
    // a header row's separator matches the column count even without a body row
    assert!(txt("<table><tr><th>a</th><th>b</th><th>c</th></tr></table>").contains("|---|---|---|"));
    // no new lines in table cells in text format
    assert!(txt("<table><tr><td>cell<br>1</td><td>cell<p>2</p></td></tr></table>").contains("| cell 1 | cell 2 |"));
    // only one header row in text format
    assert_eq!(
        txt("<table><tr><th>a</th><th>b</th></tr><tr><th>c</th><th>d</th></tr></table>").matches("---|").count(),
        2
    );
    // links: this gets through (for now)
    assert_eq!(txt("<table><tr><td><a href=\"link.html\">a</a></td></tr></table>"), "| a |");
    // link: this is filtered out
    assert_eq!(txt(&format!("<table><tr><td><a href=\"link.html\">{}</a></td></tr></table>", "abc".repeat(100))), "");
    assert_eq!(txt(&format!("<table><tr><td><a href=\"link.html\">{}</a></td></tr></table>", " ".repeat(100))), "");
}

#[test]
fn table_image_in_cell() {
    let url = "http://aa.bb/c.jpg";
    let cases = [
        (format!("<td>a<img src=\"{url}\" alt=\"img\"/><span>a</span></td>"), format!("a ![img]({url}) a")),
        (
            format!("<td><a href=\"{url}\"><img src=\"{url}\" alt=\"img\"/><span>a</span></a></td>"),
            format!("![img]({url}) a"),
        ),
        (format!("<td><img src=\"{url}\" alt=\"img\"/><span>a</span></td>"), format!("![img]({url}) a")),
        (
            format!("<td><img src=\"{url}\" alt=\"img1\"/><span>a</span><img src=\"{url}\" alt=\"img2\"/></td>"),
            format!("![img1]({url}) a ![img2]({url})"),
        ),
    ];
    for (cell, expected) in cases {
        let page = format!(
            "<html><body><article><table><tr><td>a</td><td>b</td><td>c</td></tr><tr>{cell}<td><p>b</p><p>c</p></td><td>d</td></tr></table></article></body></html>"
        );
        let result = zero(&page, |args| {
            args.fast = true;
            args.output_format = Format::Markdown;
            args.include_images = true;
            args.include_tables = true;
        });
        assert_eq!(result, Some(format!("| a | b | c | \n| {expected} | b c | d |")), "{cell}");
    }
}

const COMBO_DOC: &str = "<html><body><article><p>Intro with a <a href=\"http://x.io/p\">link</a> and <b>bold</b> word.</p><table><tr><td>h1</td><td>h2</td></tr><tr><td><a href=\"http://x.io/c\"><b>bold link</b></a></td><td><img src=\"http://x.io/i.jpg\" alt=\"pic\"/></td></tr></table></article></body></html>";

fn combo(off: &str) -> Option<String> {
    zero(COMBO_DOC, |args| {
        args.output_format = Format::Markdown;
        args.include_links = off != "include_links";
        args.include_formatting = Some(off != "include_formatting");
        args.include_images = off != "include_images";
        args.include_tables = off != "include_tables";
    })
}

#[test]
fn combined_links_formatting_images_tables() {
    assert_eq!(
        combo("").as_deref(),
        Some(
            "Intro with a [link](http://x.io/p) and **bold** word.\n\n| h1 | h2 | \n| [**bold link**](http://x.io/c) | ![pic](http://x.io/i.jpg) |"
        )
    );
}

#[test]
fn combined_flags_toggle_off() {
    let cases = [
        (
            "include_links",
            "Intro with a link and **bold** word.\n\n| h1 | h2 | \n| **bold link** | ![pic](http://x.io/i.jpg) |",
        ),
        (
            "include_formatting",
            "Intro with a [link](http://x.io/p) and bold word.\n| h1 | h2 | \n| [bold link](http://x.io/c) | ![pic](http://x.io/i.jpg) |",
        ),
        (
            "include_images",
            "Intro with a [link](http://x.io/p) and **bold** word.\n\n| h1 | h2 | \n| [**bold link**](http://x.io/c) |  |",
        ),
        ("include_tables", "Intro with a [link](http://x.io/p) and **bold** word."),
    ];
    for (off, expected) in cases {
        assert_eq!(combo(off).as_deref(), Some(expected), "{off}");
    }
}

const COLSPAN_ROWS: &str = "<td>b</td></tr><tr><td>c</td><td>d</td><td>e</td></tr></table>";

#[test]
fn table_colspan_padding() {
    assert!(table_txt(&format!("<table><tr><td colspan='2'>a</td>{COLSPAN_ROWS}")).unwrap().contains("| a |  | b |"));
}

#[test]
fn table_footer_after_body() {
    let result = table_txt("<table><thead><tr><th>Item</th><th>Qty</th></tr></thead><tfoot><tr><td>Total</td><td>19</td></tr></tfoot><tbody><tr><td>Cable</td><td>12</td></tr><tr><td>Hub</td><td>7</td></tr></tbody></table>").unwrap();
    let at = |needle: &str| result.find(needle).unwrap_or_else(|| panic!("{needle} in {result}"));
    assert!(
        at("| Item | Qty |") < at("| Cable | 12 |")
            && at("| Cable | 12 |") < at("| Hub | 7 |")
            && at("| Hub | 7 |") < at("| Total | 19 |")
    );
}

#[test]
fn table_head_td_cells() {
    let table = |open: &str, close: &str| {
        format!(
            "<table><thead><tr>{open}Item{close}{open}Qty{close}</tr></thead><tbody><tr><td>Cable</td><td>12</td></tr></tbody></table>"
        )
    };
    let result = table_txt(&table("<td>", "</td>")).unwrap();
    assert!(result.contains("| Item | Qty | \n|---|---|\n| Cable | 12 |"), "{result}");
    assert_eq!(result, table_txt(&table("<th>", "</th>")).unwrap());
}

#[test]
fn table_bad_span_attr_treated_as_colspan1() {
    for bad in ["span=\"2\"", "span=\"2.1\"", "span=\"-1\"", "span=\"abc\""] {
        assert!(
            table_txt(&format!("<table><tr><td {bad}>a</td>{COLSPAN_ROWS}")).unwrap().contains("| a | b |  |"),
            "{bad}"
        );
    }
}

#[test]
fn table_huge_or_bad_colspan_no_crash() {
    for first in [
        "<td colspan=\"9007199254740991\">a</td>",
        "<th colspan=\"9007199254740991\">a</th>",
        "<td colspan=\"2x\">a</td>",
    ] {
        assert!(table_txt(&format!("<table><tr>{first}{COLSPAN_ROWS}")).is_some(), "{first}");
    }
}

#[test]
fn colspan_zero_trust() {
    for (colspan, expected) in [("1", 1), ("3", 3), ("12", 12), ("²", 1), ("1²", 1), ("2x", 1), ("", 1), ("-2", 1)] {
        let mut dom = Dom::new();
        let cell = xml_body(&mut dom, &format!("<td colspan=\"{colspan}\">x</td>"));
        assert_eq!(trafilatura::main_extractor::span(&dom, cell, "colspan"), expected, "{colspan:?}");
    }
}

#[test]
fn table_rowspan() {
    let cases = [
        ("<tr><td rowspan='2'>x</td><td>a</td></tr><tr><td>b</td></tr>", "| x | a | \n|  | b |"),
        ("<tr><td rowspan='2' colspan='2'>big</td><td>c</td></tr><tr><td>x</td></tr>", "|  |  | x |"),
        (
            "<tr><td>a</td><td rowspan='2'>b</td><td>c</td></tr><tr><td>x</td></tr><tr><td>d</td><td>e</td><td>f</td></tr>",
            "| d | e | f |",
        ),
        ("<tr><td rowspan='3'>a</td><td>b</td></tr><tr></tr><tr><td>c</td></tr>", "| a | b | \n|  | c |"),
        ("<tr><td rowspan='2'>a</td><td>b</td></tr><tr></tr><tr><td>c</td><td>d</td></tr>", "| a | b | \n| c | d |"),
    ];
    for (table, suffix) in cases {
        let result = table_md(&format!("<table>{table}</table>"), |_| {}).unwrap();
        assert!(result.ends_with(suffix), "{table}: {result:?}");
    }
}

#[test]
fn table_empty_cells_and_rows() {
    let cases = [
        ("<table><tr><td></td><td>b</td></tr></table>", "|  | b |"),
        ("<table><tr><td>a</td><td></td></tr></table>", "| a |  |"),
        ("<table><tr><td>a</td><td>b</td></tr><tr><td></td><td></td></tr></table>", "| a | b |"),
        (
            "<table><tr><td>a</td><td>c</td></tr><tr><td></td><td></td></tr><tr><td>d</td><td>e</td></tr></table>",
            "| a | c | \n| d | e |",
        ),
        ("<table><tr><td>a</td><td>c</td></tr><tr></tr><tr><td>d</td><td>e</td></tr></table>", "| a | c | \n| d | e |"),
    ];
    for (html, suffix) in cases {
        let result = table_md(html, |_| {}).unwrap();
        assert!(result.ends_with(suffix), "{html}: {result:?}");
    }
}

#[test]
fn xml_table_preserves_empty_cells() {
    let cases: [(&str, [Option<&str>; 3]); 5] = [
        ("<td></td><td>b</td><td>c</td>", [None, Some("b"), Some("c")]),
        ("<td>a</td><td></td><td>c</td>", [Some("a"), None, Some("c")]),
        ("<td>a</td><td>b</td><td></td>", [Some("a"), Some("b"), None]),
        ("<td colspan='2'>a</td><td>c</td>", [Some("a"), None, Some("c")]),
        ("<td>a</td><td><p></p></td><td>c</td>", [Some("a"), None, Some("c")]),
    ];
    for format in [Format::Xml, Format::XmlTei] {
        for (first_row, expected) in cases {
            let result = extract_doc(
                &format!("<table><tr>{first_row}</tr><tr><td>d</td><td>e</td><td>f</td></tr><tr><td></td><td></td></tr></table>"),
                true,
                |args| {
                    args.output_format = format;
                    args.include_tables = true;
                },
            )
            .unwrap();
            let mut dom = Dom::new();
            let root = xml_body(&mut dom, &result);
            let rows: Vec<Vec<Option<String>>> = dom
                .iter_tags(root, &["table"])
                .into_iter()
                .flat_map(|table| dom.children(table).to_vec())
                .filter(|row| dom.is(*row, "row"))
                .map(|row| dom.children(row).iter().map(|cell| dom.text(*cell).map(str::to_owned)).collect())
                .collect();
            let expected: Vec<Option<String>> = expected.iter().map(|cell| cell.map(str::to_owned)).collect();
            let following: Vec<Option<String>> = ["d", "e", "f"].iter().map(|cell| Some((*cell).to_owned())).collect();
            assert_eq!(rows, [expected, following], "{format:?} {first_row}");
        }
    }
}

#[test]
fn table_cell_list_no_row_break() {
    let result =
        table_md("<table><tr><td><ul><li>i1</li><li>i2</li></ul></td><td>b</td></tr></table>", |_| {}).unwrap();
    let row = result.split("\n\n").last().unwrap();
    assert!(!row.contains('\n') && row.ends_with("| b |"), "{row:?}");
}

#[test]
fn table_cell_block_elements_flattened() {
    let cases = [
        ("<table><tr><td><h2>Title</h2></td><td>b</td></tr></table>", "| Title | b |", false),
        ("<table><tr><td><p>para</p></td><td>b</td></tr></table>", "| para | b |", false),
        ("<table><tr><td><h2>Title</h2>txt</td><td>b</td></tr></table>", "| Title txt | b |", false),
        ("<table><tr><td><ul><li>i1</li><li>i2</li></ul></td><td>b</td></tr></table>", "| i1 i2 | b |", true),
    ];
    for (html, suffix, recall) in cases {
        let result = table_md(html, |args| args.favor_recall = recall).unwrap();
        assert!(result.ends_with(suffix), "{html}: {result:?}");
    }
}

#[test]
fn table_cell_keeps_nested_formatting() {
    let cases = [
        ("**bold**", "<p><b>bold</b></p>", "formatting"),
        ("![a](/i.jpg)", "<p><img src='/i.jpg' alt='a'></p>", "images"),
        ("pre **mid** post", "<p>pre <b>mid</b> post</p>", "formatting"),
        ("x ~~gone~~ y", "<p>x <del>gone</del> y</p>", "formatting"),
        ("x `c` y", "<p>x <code>c</code> y</p>", "formatting"),
    ];
    for (expected, cell, flag) in cases {
        let result = table_md(&format!("<table><tr><td>{cell}</td><td>x</td></tr></table>"), |args| {
            if flag == "formatting" {
                args.include_formatting = Some(true);
            } else {
                args.include_images = true;
            }
        })
        .unwrap();
        assert!(result.contains(expected), "{cell}: {result}");
    }
}

#[test]
fn table_cell_escaping_stays_out_of_xml() {
    let doc = format!(
        "<html><body><article><p>{}</p><table><tr><td><code>x | y<code>z | w</code></code></td></tr></table></article></body></html>",
        "A paragraph long enough to clear the minimum extracted size without any trouble. ".repeat(3)
    );
    for format in [Format::Xml, Format::XmlTei] {
        let result = common::extract(&doc, |args| {
            args.output_format = format;
            args.include_tables = true;
            args.include_formatting = Some(true);
            args.fast = true;
        })
        .unwrap_or_default();
        assert!(result.contains("x | y z | w") && !result.contains("\\|"), "{format:?}: {result}");
    }
}

#[test]
fn include_images_does_not_truncate() {
    let lead =
        "This single lead paragraph is deliberately long enough to exceed the minimum extracted size. ".repeat(4);
    let continuation: String = (1..5)
        .map(|i| format!("<p>Continuation paragraph {i} that must also survive extraction in full here.</p>"))
        .collect();
    let doc = format!(
        "<html><body><article><img src='/lead.jpg' alt='lead'><p>{lead}</p></article><div id='content'>{continuation}</div></body></html>"
    );
    let result = common::extract(&doc, |args| {
        args.output_format = Format::Txt;
        args.include_images = true;
    })
    .unwrap_or_default();
    assert!(result.contains("/lead.jpg"), "{result}");
    assert!((1..5).all(|i| result.contains(&format!("Continuation paragraph {i}"))), "{result}");
}

#[test]
fn short_document_fallback_preserves_image() {
    let first = "Some reasonably long paragraph of body text that trafilatura will keep because it is clearly the main content of this document and not navigation furniture.";
    let second = "A second paragraph that follows the figure and continues the argument at length.";
    let img = "<img src=\"https://cdn.test/a.png\" alt=\"a chart\"/>";
    let doc = format!("<html><body><article><p>{first}</p>{img}<p>{second}</p></article></body></html>");
    let result = common::extract(&doc, |args| {
        xml_format(args);
        args.include_images = true;
        args.include_links = true;
    })
    .unwrap_or_default();
    assert!(result.contains("<graphic src=\"https://cdn.test/a.png\" alt=\"a chart\"/>"), "{result}");
    // wild-text recovery must not append an image paragraph the main pass already kept
    let doc = doc.replace(img, &format!("<p>{img}</p>"));
    for fast in [true, false] {
        let result = common::extract(&doc, |args| {
            xml_format(args);
            args.include_images = true;
            args.fast = fast;
        })
        .unwrap_or_default();
        assert_eq!(result.matches("<graphic").count(), 1, "fast={fast}: {result}");
    }
    // recall-mode recovery: the image in the table cell is checked against the live body
    let doc = "<html><body><div>Intro text <table><tr><td><img src=\"https://cdn.test/t.png\" alt=\"cell\"/></td></tr></table></div><p>Short page text.</p></body></html>";
    for fast in [true, false] {
        let result = common::extract(doc, |args| {
            xml_format(args);
            args.include_images = true;
            args.fast = fast;
            args.favor_recall = true;
        })
        .unwrap_or_default();
        assert_eq!(result.matches("<graphic src=\"https://cdn.test/t.png\"").count(), 1, "fast={fast}: {result}");
    }
    // an image inside inline code is kept by the main pass, recovery must not append it again
    let doc = "<html><body><article><p>First paragraph with enough words here.</p><span>Some words <b><code><img src=\"https://cdn.test/c.png\" alt=\"code\"/></code></b> more words.</span></article></body></html>";
    let result = common::extract(doc, |args| {
        xml_format(args);
        args.include_images = true;
        args.include_formatting = Some(true);
    })
    .unwrap_or_default();
    assert_eq!(result.matches("<graphic src=\"https://cdn.test/c.png\"").count(), 1, "{result}");
}

#[test]
fn longer_fallback_can_replace_requested_image() {
    let recovered = "Recovered canonical article body with meaningful information and complete sentences. ".repeat(12);
    let payload = serde_json::json!({"@type": "Article", "articleBody": recovered}).to_string();
    let doc = format!(
        "<html><head><script type=\"application/ld+json\">{payload}</script></head><body><article><p>A short visible article paragraph below the extraction threshold.</p><img src=\"chart.png\" alt=\"chart\"/></article></body></html>"
    );
    let result = common::extract(&doc, |args| {
        xml_format(args);
        args.include_images = true;
    })
    .unwrap_or_default();
    assert!(result.contains("Recovered canonical article body"), "{result}");
    assert!(!result.contains("<graphic"));
}

fn txt(page: &str, set: impl FnOnce(&mut Args)) -> String {
    common::extract(page, |args| {
        args.output_format = Format::Txt;
        set(args);
    })
    .unwrap_or_default()
}

#[test]
fn no_duplicate_content() {
    let dup768 = "<!doctype html><body><main><article><div><br>Line that has to have at least 125 characters for the bug to appear so here is some filler text text text text text text text</div></article></main></body></html>";
    assert_eq!(txt(dup768, |_| {}).matches("Line that has to have").count(), 1);
    let dup817 = "<html><body><div id='content'><p>Authoritative taxonomy of but let us leave it as it is 1 2 3</p></div><p>some text long enough not to skip and printed twice on this line some text long enough not to skip and printed twice on this line</p></body></html>";
    assert_eq!(txt(dup817, |_| {}).matches("Authoritative taxonomy").count(), 1);
    let dup879 = "<html><body><nav>menu chrome</nav><article><h1>The Example Chronicle</h1><p>First synthetic paragraph of adequate length for extraction to engage properly.</p><p>Second synthetic paragraph, also long enough to matter for the extractor.</p></article><footer>footer chrome</footer></body></html>";
    for doc in [dup879.to_owned(), dup879.replace("article>", "main>")] {
        let out = txt(&doc, |_| {});
        assert_eq!(out.matches("First synthetic paragraph").count(), 1, "{out}");
        assert_eq!(out.matches("Second synthetic paragraph").count(), 1, "{out}");
    }
}

#[test]
fn short_document_keeps_structure() {
    let doc = "<html><body><article><h1>Notice Title</h1><p>This municipal notice concerns the closure of the main road for repairs.</p><ul><li>Detour signposted east</li><li>Works end on Friday</li></ul></article></body></html>";
    let result = common::extract(doc, |args| {
        args.output_format = Format::Markdown;
        args.include_formatting = Some(true);
    })
    .unwrap_or_default();
    assert!(result.contains("# Notice Title") && result.contains("- Detour signposted east"), "{result}");
}

#[test]
fn short_document_baseline_rescue_accepted() {
    let body: Vec<String> =
        (0..6).map(|i| format!("Sentence {i} of a body that arrives only as structured data.")).collect();
    let doc = format!(
        "<html><body><script type=\"application/ld+json\">{{\"@type\": \"Article\", \"articleBody\": \"{}\"}}</script></body></html>",
        body.join(" ")
    );
    assert!(txt(&doc, |_| {}).contains("Sentence 3 of a body"));
}

#[test]
fn no_duplicate_content_list_item() {
    let options = options();
    let para = "This is a moderately long description paragraph exceeding the fifty character dedup threshold here.";
    let mut dom = Dom::new();
    let tree = html_tree(
        &mut dom,
        &format!("<html><body><article><dl><dt>Term</dt><dd><p>{para}</p></dd></dl></article></body></html>"),
    );
    let cleaned = trafilatura::htmlprocessing::tree_cleaning(&mut dom, tree, &options);
    let converted = trafilatura::htmlprocessing::convert_tags(&mut dom, cleaned, &options, None);
    let (_, text) = trafilatura::main_extractor::extract_content(&mut dom, converted, &options);
    assert_eq!(text.matches(para).count(), 1);
}

#[test]
fn no_duplicate_content_nonadjacent() {
    let dup = format!("{} short duplicate description text for the list item here right now please.", "X".repeat(30));
    let wild = format!(
        "{} this is genuinely separate wild text living outside the article container elsewhere in the page body content over here, quite far removed from it.",
        "Y".repeat(30)
    );
    let page = format!(
        "<html><body><p>{wild}</p><article><dl><dt>Term</dt><dd><p>{dup}</p></dd></dl></article></body></html>"
    );
    let result = txt(&page, |args| args.fast = true);
    assert_eq!(result.matches(&dup).count(), 1, "{result}");
    assert_eq!(result.matches(&wild).count(), 1, "{result}");
    assert!(result.contains("Term"));
}

#[test]
fn no_duplicate_content_short_elements() {
    let body = "<p>this is sample intro</p><h3 class=\"wp-block-heading\">intro 2</h3><p>table below</p><figure class=\"wp-block-table\"><table><tbody><tr><td>a</td><td>b</td><td></td></tr><tr><td>f</td><td>s</td><td>s</td></tr><tr><td>g</td><td></td><td>b</td></tr></tbody></table></figure><p>header table below</p><figure class=\"wp-block-table\"><table><thead><tr><th>b</th><th>s</th><th>h</th></tr></thead><tbody><tr><td>a</td><td>b</td><td></td></tr><tr><td>f</td><td>s</td><td>s</td></tr><tr><td>g</td><td></td><td>b</td></tr></tbody></table></figure><p>list below</p><ul><li>this is 1</li><li>this is 2</li><li>this is 3</li></ul><p>numbered list below</p><ol><li>this is 1</li><li>this is 2</li><li>this is 3</li></ol>";
    let doc = format!("<html><body><div class=\"entry-content\">{body}</div></body></html>");
    assert_eq!(txt(&doc, |args| args.fast = true).matches("this is sample intro").count(), 1);
}

#[test]
fn recover_wild_text_inline_formatting_dedup() {
    let para = "This paragraph has Hyper<b>link</b>ed formatting inside and needs to be comfortably longer than the fifty character dedup gate to be caught by the substring check.";
    let doc = format!("<html><body><article><dl><dt>Term one</dt><dd><p>{para}</p></dd></dl></article></body></html>");
    let result = txt(&doc, |args| {
        args.include_formatting = Some(true);
        args.fast = true;
    });
    assert_eq!(result.matches("formatting inside").count(), 1, "{result}");
}

#[test]
fn recover_wild_text_dedup_scan_cap() {
    // the fork patches the scan cap of the module; the port's function takes it
    let options = Options { focus: trafilatura::settings::Focus::Recall, ..options() };
    let container =
        "The quick brown fox jumps over the lazy dog while the sun was setting slowly over the meadow today.";
    let substring_dup = "quick brown fox jumps over the lazy dog while the sun was setting slowly";
    assert!(container.contains(substring_dup));
    assert!(substring_dup.chars().count() > trafilatura::settings::MIN_DUPLICATE_LENGTH);
    let filler = "Zebra quokka platypus wallaby echidna kookaburra numbat bilby quoll dingo marsupial. ".repeat(4);
    let run = |cap: usize| {
        let mut dom = Dom::new();
        let tree = html_tree(
            &mut dom,
            &format!("<html><body><div>{filler}</div><div>{container}</div><div>{substring_dup}</div></body></html>"),
        );
        let body = dom.element("body");
        let result =
            trafilatura::main_extractor::recover_wild_text_with_cap(&mut dom, tree, body, &options, None, &[], cap);
        dom.children(result).iter().map(|elem| trim(&dom.itertext(*elem).concat())).collect::<Vec<String>>()
    };
    assert!(!run(filler.len() + container.len() + 100).iter().any(|text| text == substring_dup));
    assert!(run(filler.len() / 4).iter().any(|text| text == substring_dup));
}

#[test]
fn paragraph_text_threshold() {
    let markups = [
        "<root/>",
        "<root><p/></root>",
        "<root><p>abc</p><p>def</p></root>",
        "<root><p>A<hi>B</hi>C<hi>D</hi>E</p>outside</root>",
        "<root><p>α中🙂</p><p>text</p></root>",
        "<root><p>A<p>B<hi>C</hi>D</p>E</p><p>F</p></root>",
        "<root><p>A<!--ignored-->B<?ignored text?>C</p></root>",
        "<root><div><p>long enough paragraph</p></div><article><p>x</p></article></root>",
    ];
    for markup in markups {
        for minimum in [0, 1, 3, 5, 6, 7, 8, 20, 100] {
            let mut dom = Dom::new();
            let tree = xml_body(&mut dom, markup);
            let texts: Vec<String> = trafilatura::xpath::XPath::compiled("//p//text()").strings(&dom, tree);
            let expected = !texts.is_empty() && texts.concat().chars().count() >= minimum;
            // the check is page-wide: the page is given
            assert_eq!(
                trafilatura::main_extractor::has_enough_paragraph_text(&dom, tree, minimum),
                expected,
                "{markup} {minimum}"
            );
        }
    }
}

#[test]
fn prune_boilerplate_table_after_nested() {
    let options = Options { tables: true, ..options() };
    let link = "<ref target=\"/x\">link text that is reasonably long over here</ref>";
    let rows: String = (0..6).map(|_| format!("<row><cell>{link}</cell></row>")).collect();
    let nested = "<row><cell><table><row><cell>x</cell></row></table></cell></row>";
    let real = "Real article content paragraph that should always survive the pruning pass intact here now.";
    let mut dom = Dom::new();
    // the tree libxml2 parses the page into: the table's rows and cells as written
    let tree = xml_body(
        &mut dom,
        &format!("<html><body><table>{rows}{nested}</table><table>{rows}</table><p>{real}</p></body></html>"),
    );
    let potential = ["table".to_owned(), "p".to_owned()].into_iter().collect();
    let pruned = trafilatura::main_extractor::prune_unwanted_sections(&mut dom, tree, &potential, &options, false, 0);
    assert!(dom.iter_tags(pruned, &["table"]).is_empty());
    assert!(find(&dom, pruned, "p").is_some());
}

#[test]
fn prune_strips_span_and_ref() {
    let page = "<html><body><p>One <span>two</span> <ref target=\"/x\">three</ref> four.</p></body></html>";
    let mut dom = Dom::new();
    let tree = html_tree(&mut dom, page);
    let potential = ["p".to_owned()].into_iter().collect();
    let pruned = trafilatura::main_extractor::prune_unwanted_sections(&mut dom, tree, &potential, &options(), false, 0);
    assert!(find(&dom, pruned, "span").is_none() && find(&dom, pruned, "ref").is_none());
    assert_eq!(trim(&dom.text_content(find(&dom, pruned, "p").unwrap())), "One two three four.");
    let tree = html_tree(&mut dom, page);
    let potential = ["p".to_owned(), "ref".to_owned()].into_iter().collect();
    let pruned = trafilatura::main_extractor::prune_unwanted_sections(&mut dom, tree, &potential, &options(), false, 0);
    assert!(find(&dom, pruned, "span").is_none() && find(&dom, pruned, "ref").is_some());
}

#[test]
fn prune_keep_teasers() {
    let options = Options { tables: true, ..options() };
    let page = "<html><body><div class=\"teaser\"><p>Real article body text that is long enough to count as genuine content here now.</p></div></body></html>";
    let potential = ["p".to_owned()].into_iter().collect();
    for (keep, kept) in [(false, false), (true, true)] {
        let mut dom = Dom::new();
        let tree = html_tree(&mut dom, page);
        let pruned =
            trafilatura::main_extractor::prune_unwanted_sections(&mut dom, tree, &potential, &options, keep, 0);
        assert_eq!(find(&dom, pruned, "p").is_some(), kept, "keep_teasers={keep}");
    }
}

#[test]
fn recall_escalation() {
    let ps: String = (0..3).map(|i| format!("<p>Wild paragraph number {i} directly under body, with enough words to pass the paragraph checks in place.</p>")).collect();
    let divs: String = (0..30).map(|i| format!("<div>Main content block {i} living in a bare div element with plenty of meaningful words to matter here today.</div>")).collect();
    let result = txt(&format!("<html><body>{ps}{divs}</body></html>"), |args| args.fast = true);
    assert_eq!(result.matches("Wild paragraph").count(), 3);
    assert_eq!(result.matches("Main content block").count(), 30);
}

fn escalation_intro() -> String {
    format!(
        "<p>{}</p>",
        "Introductory paragraph with regular prose content that is moderately long and clearly meaningful, providing enough text to exceed the minimum extraction size threshold used by the extractor. ".repeat(2)
    )
}

fn intro_text() -> String {
    escalation_intro().trim_start_matches("<p>").trim_end_matches("</p>").trim().to_owned()
}

#[test]
fn recall_escalation_justext() {
    let messages: Vec<String> = (0..8)
        .map(|i| format!("Message number {i} contains substantial discussion content with plenty of genuine words and enough length to be recognized as real text by a paragraph density classifier, not boilerplate at all today, said the author."))
        .collect();
    let divs: String = messages.iter().map(|message| format!("<div class='sidebar'>{message}</div>")).collect();
    for focus in ["balanced", "recall", "precision"] {
        for layout in ["bare", "content"] {
            let intro = if layout == "bare" {
                escalation_intro()
            } else {
                format!("<div id='content'>{}</div>", escalation_intro())
            };
            let doc = format!("<html><body>{intro}{divs}</body></html>");
            let result = common::extract(&doc, |args| {
                args.favor_recall = focus == "recall";
                args.favor_precision = focus == "precision";
            });
            let expected = if focus == "precision" {
                intro_text()
            } else {
                std::iter::once(intro_text()).chain(messages.iter().cloned()).collect::<Vec<_>>().join("\n")
            };
            assert_eq!(result.as_deref(), Some(expected.as_str()), "{focus} {layout}");
        }
    }
}

#[test]
fn recall_escalation_rejected_justext() {
    // the fork counts the calls of its stages with mocks; here the stages are given, wrapped
    use std::cell::Cell;
    let menus: String =
        (0..200).map(|i| format!("<div class='sidebar'>Menu entry number {i} of the page.</div>")).collect();
    let doc = format!("<html><body><div id='content'>{}</div>{menus}</body></html>", escalation_intro());
    for focus in ["balanced", "recall", "precision"] {
        for fast in [false, true] {
            let (pages, rescues, retries) = (Cell::new(0), Cell::new(0), Cell::new(0));
            let mut stages = trafilatura::core::Stages {
                content: Box::new(trafilatura::main_extractor::extract_content),
                page_text: Box::new(|dom, tree| {
                    pages.set(pages.get() + 1);
                    trafilatura::baseline::html2txt_tree(dom, tree, true)
                }),
                justext: Box::new(|dom, tree, options| {
                    rescues.set(rescues.get() + 1);
                    trafilatura::external::justext_rescue(dom, tree, options)
                }),
                retry: Box::new(|dom, tree, options, url| {
                    retries.set(retries.get() + 1);
                    let default = &mut trafilatura::core::Stages::default();
                    (default.retry)(dom, tree, options, url)
                }),
            };
            let mut args = Args {
                fast,
                favor_recall: focus == "recall",
                favor_precision: focus == "precision",
                ..Args::default()
            };
            args.config = None;
            let result = trafilatura::core::extract_with(&doc, &args.options(), &[], None, &mut stages);
            drop(stages);
            assert_eq!(result.as_deref(), Some(intro_text().as_str()), "{focus} fast={fast}");
            assert_eq!(rescues.get(), usize::from(!fast && focus != "precision"), "{focus} fast={fast}");
            assert_eq!(retries.get(), usize::from(focus == "balanced"), "{focus} fast={fast}");
            if fast && focus == "recall" {
                assert_eq!(pages.get(), 0);
            }
        }
    }
}

#[test]
fn recall_escalation_justext_over_longer_retry() {
    // the fork replaces the stages with fixed candidates; here they are given
    let candidate = |dom: &mut Dom, label: &str, words: usize| {
        let body = dom.element("body");
        let paragraph = dom.sub_element(body, "p");
        dom.set_text(paragraph, Some(format!("{label} ").repeat(words)));
        (body, format!("{label} ").repeat(words))
    };
    let messages: String =
        (0..200).map(|i| format!("<div class='sidebar'>Menu entry number {i} of the page.</div>")).collect();
    let doc = format!("<html><body>{}{messages}</body></html>", escalation_intro());
    for (justext_words, winner) in [(1000, "justext"), (40, "retry")] {
        let mut stages = trafilatura::core::Stages {
            justext: Box::new(move |dom, _, _| candidate(dom, "justext", justext_words)),
            retry: Box::new(move |dom, _, _, _| candidate(dom, "retry", 2000)),
            ..trafilatura::core::Stages::default()
        };
        let options = Options { format: Format::Txt, ..Options::default() };
        let result = trafilatura::core::extract_with(&doc, &options, &[], None, &mut stages).unwrap_or_default();
        assert!(result.starts_with(winner), "{justext_words}: {}", &result[..result.len().min(40)]);
    }
}

fn formatted_comment_doc(comment: &str) -> String {
    let article: String = (0..6).map(|i| format!("<p>Article paragraph number {i} with plenty of text to be extracted properly by the main extractor here.</p>")).collect();
    format!(
        "<html><body><article>{article}</article><div id=\"comments\"><div class=\"comment\">{comment}</div></div></body></html>"
    )
}

#[test]
fn comments_keep_inline_formatting_in_paragraph() {
    let first = "I really love this post, thanks a lot for sharing it with everybody here.";
    let second = "Another reader also found this article useful and left a separate comment.";
    let document = formatted_comment_doc(&format!(
        "<p>I really  <b>love</b>   this post, <i>thanks</i>  a lot for sharing it with everybody here.</p><p>{second}</p>"
    ));
    for format in [Format::Txt, Format::Markdown, Format::Json, Format::Xml] {
        for fast in [false, true] {
            let result = common::extract(&document, |args| {
                args.output_format = format;
                args.include_formatting = Some(true);
                args.include_comments = true;
                args.fast = fast;
            })
            .unwrap();
            match format {
                Format::Xml => {
                    let mut dom = Dom::new();
                    let tree = xml_body(&mut dom, &result);
                    let comments = child(&dom, tree, "comments").unwrap();
                    assert_eq!(child_tags(&dom, comments), ["p", "p"]);
                    let first_comment = dom.children(comments)[0];
                    assert_eq!(dom.itertext(first_comment).concat(), first);
                    let rends: Vec<&str> =
                        dom.children(first_comment).iter().map(|elem| dom.get_or_empty(*elem, "rend")).collect();
                    assert_eq!(rends, ["#b", "#i"]);
                    assert_eq!(dom.text(dom.children(comments)[1]), Some(second));
                }
                _ => {
                    let (text, expected) = if format == Format::Json {
                        let json: serde_json::Value = serde_json::from_str(&result).unwrap();
                        (json["comments"].as_str().unwrap().to_owned(), first.to_owned())
                    } else {
                        (
                            result,
                            "I really **love** this post, *thanks* a lot for sharing it with everybody here."
                                .to_owned(),
                        )
                    };
                    assert_eq!(text.matches(&expected).count(), 1, "{format:?} fast={fast}: {text}");
                    assert_eq!(text.matches(second).count(), 1);
                }
            }
        }
    }
}

#[test]
fn comments_preserve_nested_inline_text() {
    let cases = [
        (
            "<p><b>Really <i>useful</i></b> article for everybody reading it today.</p>",
            "Really useful article for everybody reading it today.",
        ),
        (
            "<p>Hyper<b>link</b>ed words stay connected in this reader comment.</p>",
            "Hyperlinked words stay connected in this reader comment.",
        ),
        (
            "<p>  I really  <b>love</b>   this post, <i>thanks</i>  a lot for sharing it with everybody here.  </p>",
            "I really love this post, thanks a lot for sharing it with everybody here.",
        ),
    ];
    for (comment, expected) in cases {
        let mut args = Args { include_formatting: Some(true), include_comments: true, ..Args::default() };
        args.output_format = Format::Txt;
        let (dom, document) =
            trafilatura::extract_with_metadata(formatted_comment_doc(comment), &args.options(), &[], None).unwrap();
        let comments = document.commentsbody.unwrap();
        assert_eq!(child_tags(&dom, comments), ["p"], "{comment}");
        assert_eq!(dom.itertext(dom.children(comments)[0]).concat(), expected);
    }
}

#[test]
fn comments_without_formatting_still_preserve_text() {
    let comment = "<p>I really <b>love</b> this post, <i>thanks</i> a lot for sharing it with everybody here.</p>";
    let result = common::extract(&formatted_comment_doc(comment), |args| {
        args.include_formatting = Some(false);
        args.include_comments = true;
    })
    .unwrap();
    assert_eq!(result.matches("I really love this post, thanks a lot for sharing it with everybody here.").count(), 1);
}

const DFP_JSONLD: &str = "<script type=\"application/ld+json\">{\"@context\":\"https://schema.org\",\"@type\":\"DiscussionForumPosting\",\"headline\":\"Test thread\"}</script>";

fn thread_doc(jsonld: &str, reply_tag: &str, intro: &str, wrap: bool) -> String {
    let replies: String = (0..8)
        .map(|i| format!("<{reply_tag} class='comment-body'>Reply number {i} contains substantial discussion content with plenty of genuine words and enough length to be recognized as real text by a paragraph density classifier, not boilerplate at all today, said the commenter.</{reply_tag}>"))
        .collect();
    let article = if wrap { format!("<article>{intro}</article>") } else { format!("<div>{intro}</div>") };
    format!(
        "<html><head>{jsonld}</head><body>{article}<div id='comments' class='comments-area'>{replies}</div></body></html>"
    )
}

#[test]
fn thread_page_reply_count() {
    let long_op: String = (0..16)
        .map(|i| format!("<p>Opening post paragraph {i} lays out the question in full detail, with context, history and several worked examples that make the thread starter alone longer than the escalation length gate, so no rescue pass can be relied upon for the replies.</p>"))
        .collect();
    let intro = escalation_intro();
    // (jsonld, reply tag, long opening post, wrapped; include_comments, fast, precision; replies in the body)
    let cases = [
        ("", "div", false, true, true, false, false, 0),
        ("", "div", false, true, true, true, false, 0),
        (DFP_JSONLD, "div", false, true, true, false, false, 8),
        ("", "div", false, false, true, false, false, 0),
        ("", "div", false, false, true, true, false, 0),
        (DFP_JSONLD, "p", false, true, true, false, false, 8),
        (DFP_JSONLD, "div", false, true, true, false, false, 8),
        (DFP_JSONLD, "p", true, true, true, false, false, 8),
        (DFP_JSONLD, "p", false, true, true, false, true, 8),
        (DFP_JSONLD, "p", false, true, true, true, false, 8),
    ];
    for (index, (jsonld, tag, long, wrap, comments, fast, precision, replies)) in cases.into_iter().enumerate() {
        let doc = thread_doc(jsonld, tag, if long { &long_op } else { &intro }, wrap);
        let result = common::extract(&doc, |args| {
            xml_format(args);
            args.include_comments = comments;
            args.fast = fast;
            args.favor_precision = precision;
        })
        .unwrap_or_default();
        let (body, comments_part) =
            result.split_once("<comments").map_or((result.as_str(), ""), |(body, rest)| (body, rest));
        assert!(body.contains(if long { "Opening post paragraph" } else { "Introductory paragraph" }), "case {index}");
        assert_eq!(body.matches("Reply number").count(), replies, "case {index}: {result}");
        assert_eq!(
            comments_part.matches("Reply number").count(),
            if comments { 8 - replies } else { 0 },
            "case {index}"
        );
    }
}

#[test]
fn recall_escalation_captured_comment_list() {
    let intro: String = (0..5)
        .map(|i| format!("<p>Article paragraph {i} stays above the rescue floor but under the escalation gate.</p>"))
        .collect();
    let replies: String = (0..20)
        .map(|i| format!("<li><p>Reply number {i} contains substantial discussion content with plenty of genuine words and enough length to be recognized as real text, said the commenter.</p></li>"))
        .collect();
    let doc = format!("<html><body><div>{intro}</div><ol class='commentlist'>{replies}</ol></body></html>");
    for fast in [false, true] {
        let result = common::extract(&doc, |args| {
            xml_format(args);
            args.include_comments = true;
            args.fast = fast;
        })
        .unwrap_or_default();
        let (body, comments) = result.split_once("<comments").unwrap();
        assert!(body.contains("Article paragraph"));
        assert_eq!(body.matches("Reply number").count(), 0, "fast={fast}");
        assert_eq!(comments.matches("Reply number").count(), 20, "fast={fast}");
    }
}

#[test]
fn escalation_retry_no_comment_capture() {
    let intro: String =
        (0..4).map(|i| format!("<li>Point number {i} of the short visible article summary text here.</li>")).collect();
    let continuation: String = (0..12)
        .map(|i| format!("<p>Continuation paragraph {i} with substantial article prose that only the recall retry can recover from inside the form wrapper element.</p>"))
        .collect();
    let replies: String = (0..8)
        .map(|i| format!("<p>Reply {i} ZQXJKVREPLY says something reasonably long about the topic at hand in this discussion thread below the article body.</p>"))
        .collect();
    let doc = format!(
        "<html><body><article><h1>Title of the page</h1><ul>{intro}</ul><form>{continuation}<div class='user-comment-area'>{replies}</div></form></article></body></html>"
    );
    let result = txt(&doc, |args| {
        args.include_comments = true;
        args.fast = true;
    });
    assert!(result.contains("Continuation paragraph 5"), "{result}");
    assert!(result.contains("ZQXJKVREPLY"));
}

#[test]
fn main_pass_excludes_comments_when_disabled() {
    let intro = "<p>Short intro under the escalation and rescue thresholds here.</p>";
    let replies: String = (0..8).map(|i| format!("<div>Reader comment number {i} that must never appear when comments are excluded, long enough to matter.</div>")).collect();
    let doc = format!(
        "<html><body><article>{intro}</article><div id='comments' class='comments-area'>{replies}</div></body></html>"
    );
    let items = replies.replace("<div>", "<li>").replace("</div>", "</li>");
    let mut pages = vec![doc];
    for (tag, class) in [("ol", "commentlist"), ("ul", "comment-list")] {
        pages.push(format!(
            "<html><body><article>{intro}</article><{tag} class='{class}'>{items}</{tag}></body></html>"
        ));
    }
    for page in &pages {
        for fast in [false, true] {
            let result = txt(page, |args| {
                args.include_comments = false;
                args.fast = fast;
            });
            assert!(result.contains("Short intro"));
            assert_eq!(result.matches("Reader comment number").count(), 0, "fast={fast}: {result}");
        }
    }
}

#[test]
fn main_pass_excludes_details_wrapped_comments() {
    let body = format!(
        "<article>{}</article>",
        "<p>Real article paragraph with enough content to be extracted normally here.</p>".repeat(3)
    );
    let comments: String =
        (0..6).map(|i| format!("<p>Reader comment number {i} that must never leak into the body text.</p>")).collect();
    let doc = format!(
        "<html><body>{body}<details id='comments'><summary>Comments</summary>{comments}</details></body></html>"
    );
    for fast in [false, true] {
        let result = txt(&doc, |args| {
            args.include_comments = false;
            args.fast = fast;
        });
        assert!(result.contains("Real article paragraph"));
        assert_eq!(result.matches("Reader comment number").count(), 0, "fast={fast}");
    }
    // a non-comment <details> is legitimate content
    let faq = "<details class='faq'><summary>More</summary><p>Kept expandable content paragraph that is genuine.</p></details>";
    assert!(txt(&format!("<html><body>{body}{faq}</body></html>"), |_| {}).contains("Kept expandable content"));
    // "commentary" is content, not reader comments
    for attr in ["id", "class"] {
        let commentary = format!(
            "<section {attr}='commentary'><p>Expert commentary paragraph that is part of the article.</p></section>"
        );
        let result =
            txt(&format!("<html><body>{body}{commentary}</body></html>"), |args| args.include_comments = false);
        assert!(result.contains("Expert commentary"), "{attr}");
    }
}

#[test]
fn comment_container_with_h1_kept() {
    let body: String =
        (0..4).map(|i| format!("<p>Article paragraph {i} with enough real prose to be the main text.</p>")).collect();
    for (tag, class) in [("div", "comments-page"), ("section", "post-comments"), ("ul", "comment-list")] {
        let mut inner = format!("<h1>Page title</h1>{body}");
        if tag == "ul" {
            inner = format!("<li>{inner}</li>");
        }
        let doc = format!("<html><body><{tag} class='{class}'>{inner}</{tag}></body></html>");
        for fast in [false, true] {
            let result = txt(&doc, |args| {
                args.include_comments = false;
                args.fast = fast;
            });
            assert!(result.contains("Article paragraph 2"), "{tag} fast={fast}: {result}");
        }
    }
}

fn article_paragraphs() -> String {
    (0..6)
        .map(|i| {
            format!("<p>Article paragraph {i} carries the actual story with enough words to be kept as main text.</p>")
        })
        .collect()
}

#[test]
fn div_text_comments_captured() {
    let replies: String = (0..3)
        .map(|i| format!("<li class='Comments-Comment'><div class='Comments-CommentCore'><div class='Comments-User'><span class='Comments-Username'>reader{i}</span><span class='Comments-Date'>2 hours ago</span></div><div>Reader reply {i} with an opinion about the story above, long enough to count as a comment.</div></div></li>"))
        .collect();
    let doc = format!(
        "<html><body><article><div class='entry-content'>{}</div><div id='comments' class='Comments'><div class='Comments-Title'>Comments</div><ul class='Comments-List'>{replies}</ul></div></article></body></html>",
        article_paragraphs()
    );
    for fast in [false, true] {
        let result = common::extract(&doc, |args| {
            xml_format(args);
            args.include_comments = true;
            args.fast = fast;
        })
        .unwrap_or_default();
        let (body, comments) = result.split_once("<comments").unwrap();
        assert_eq!(body.matches("Article paragraph").count(), 6, "fast={fast}");
        assert!(!body.contains("Reader reply"));
        assert_eq!(comments.matches("Reader reply").count(), 3, "fast={fast}: {comments}");
        assert!(!result.contains("reader0") && !result.contains("2 hours ago"));
        assert!(!comments.contains(">Comments<"));
        let without = txt(&doc, |args| {
            args.include_comments = false;
            args.fast = fast;
        });
        assert!(without.contains("Article paragraph 5") && !without.contains("Reader reply"));
    }
}

#[test]
fn audio_player_widget_discarded() {
    // text-to-speech player widgets ('listen to this article') are not part of the article
    let paragraphs: String = (0..6)
        .map(|i| {
            format!("<p>Article paragraph {i} carries the actual story with enough words to be kept as main text.</p>")
        })
        .collect();
    for class in ["AudioPlayer wp-block-ee-audio-player", "audio-player"] {
        let player = format!(
            "<div class='{class}'><h3>Listen to this article</h3><p>Audio generated by AI</p>\
             <div><span>0:00</span> / <span>3:12</span></div></div>"
        );
        let doc = format!("<html><body><article>{player}{paragraphs}</article></body></html>");
        for fast in [false, true] {
            let result = txt(&doc, |args| args.fast = fast);
            assert!(result.contains("Article paragraph 5"), "{class} fast={fast}: {result}");
            assert!(!result.contains("Listen to this article"), "{class} fast={fast}: {result}");
            assert!(!result.contains("Audio generated"), "{class} fast={fast}: {result}");
        }
    }
}

#[test]
fn adblock_notices_and_preferred_source_discarded() {
    let first = "The report describes how residents prepared for the opening of a new public park. \
                 Volunteers from three nearby schools spent the spring planting trees along the paths.";
    let second = "The park will open on Saturday and will include walking paths and a playground. \
                  The town council will ask visitors for feedback before starting work on the next section.";
    for (class, boilerplate) in [
        ("c-article-detail-card js-adchecker-screen is-hidden", "<h2>Ads are disabled</h2><p>Please allow ads.</p>"),
        ("c-article-detail-card js-adchecker-screen", "<h2>Ads are disabled</h2><p>Please allow ads.</p>"),
        ("adblock-notice", "<p>Please allow ads.</p>"),
        (
            "siu-preferred-source",
            "<p>Follow this publication on Google.</p><a href=\"https://google.com/preferences/source?q=example.org\">\
             Add as preferred source</a>",
        ),
    ] {
        let doc = format!(
            "<html><body><article><p class=\"reading is-hidden-print adblock-analysis preferred-source-analysis\">{first}</p>\
             <div class=\"{class}\">{boilerplate}</div><p>{second}</p></article></body></html>"
        );
        for fast in [false, true] {
            let result = common::extract(&doc, |args| args.fast = fast);
            assert_eq!(result.as_deref(), Some(format!("{first}\n{second}").as_str()), "{class} fast={fast}");
        }
    }
}

#[test]
fn infinite_scroll_container_with_h1_kept() {
    let real = "<p>Real article paragraph with enough content to be extracted normally here.</p>".repeat(4);
    let appended = "<p>Appended follow-up story text that belongs to another article entirely.</p>".repeat(4);
    for fast in [false, true] {
        let doc = format!(
            "<html><body><div class='site-content infinite-scroll-container'><article><h1>Real title</h1>{real}</article></div></body></html>"
        );
        assert!(txt(&doc, |args| args.fast = fast).contains("Real article paragraph"));
        // still pruned: an infinite-scroll container without an h1, an mvp container even with one
        for (class, head) in [("infinite-scroll", "h2"), ("mvp-post-add-box", "h1")] {
            let doc = format!(
                "<html><body><article><h1>Real title</h1>{real}<div class='{class}'><{head}>Next story</{head}>{appended}</div></article></body></html>"
            );
            let result = txt(&doc, |args| args.fast = fast);
            assert!(result.contains("Real article paragraph"));
            assert!(!result.contains("Appended follow-up"), "{class} fast={fast}");
        }
    }
}

#[test]
fn infinite_scroll_container_with_primary_h2_kept() {
    let paragraphs: Vec<String> = (0..4)
        .map(|i| format!("Workshop paragraph {i}: volunteers repaired bicycles and recorded the spare parts needed. Organizers demonstrated the tools and explained safe maintenance procedures to visitors."))
        .collect();
    let body: String = paragraphs.iter().map(|text| format!("<p>{text}</p>")).collect();
    let doc = format!(
        "<html><body><div class='infinite-scroll'><nav><a href='/'>Home</a></nav><div class='article'><h2>Community workshop</h2><div id='content'>{body}</div></div></div></body></html>"
    );
    for mode in ["", "precision", "fast"] {
        let result = common::extract(&doc, |args| {
            args.favor_precision = mode == "precision";
            args.fast = mode == "fast";
        })
        .unwrap_or_default();
        for text in &paragraphs {
            assert!(result.contains(text.as_str()), "{mode}: {result}");
        }
        assert!(!result.contains("Home"));
    }
}

#[test]
fn infinite_scroll_h2_preview_before_h1_pruned() {
    let mut dom = Dom::new();
    let tree = html_tree(
        &mut dom,
        "<html><body><div class='infinite-scroll'><h2>Preview</h2></div><article><h1>Real title</h1></article></body></html>",
    );
    let selected = trafilatura::xpaths::RAW_TREE_PRUNE_XPATH[0].select(&dom, tree);
    let divs = trafilatura::xpath::XPath::compiled("//div").select(&dom, tree);
    assert_eq!(selected, divs);
}

#[test]
fn compare_extraction_justext_override() {
    let cases = [(true, 350, 100, false), (true, 250, 100, true), (false, 150, 149, false), (false, 150, 300, true)];
    for (unclean, own_len, jt_len, expect_jt) in cases {
        let jt_text = "j".repeat(jt_len);
        let mut dom = Dom::new();
        let empty_tree = html_tree(&mut dom, "<html><body></body></html>");
        let body = html_tree(
            &mut dom,
            if unclean { "<body><p>text</p><aside>x</aside></body>" } else { "<body><p>text</p></body>" },
        );
        let own = "a".repeat(own_len);
        let justext = jt_text.clone();
        let mut fallbacks = trafilatura::external::Fallbacks {
            justext: Box::new(move |dom, _, _| {
                let jt_body = dom.element("body");
                let paragraph = dom.sub_element(jt_body, "p");
                dom.set_text(paragraph, Some(justext.clone()));
                (jt_body, justext.clone())
            }),
            ..trafilatura::external::Fallbacks::default()
        };
        let (_, text) = trafilatura::external::compare_extraction_with(
            &mut dom,
            empty_tree,
            body,
            own.clone(),
            &options(),
            &mut fallbacks,
        );
        assert_eq!(text, if expect_jt { jt_text } else { own }, "unclean={unclean} own={own_len} jt={jt_len}");
    }
}

#[test]
fn compare_extraction_justext_input_cleaned() {
    let long = "This sentence is long enough to be classified as content by itself. ".repeat(3);
    let mut dom = Dom::new();
    let tree =
        html_tree(&mut dom, &format!("<html><body><p>{long}</p><dialog><p>Dialog {long}</p></dialog></body></html>"));
    let mut fallbacks = trafilatura::external::Fallbacks {
        readability: Box::new(|dom, _| dom.element("body")),
        ..trafilatura::external::Fallbacks::default()
    };
    let body = dom.element("body");
    let (_, text) =
        trafilatura::external::compare_extraction_with(&mut dom, tree, body, String::new(), &options(), &mut fallbacks);
    assert_eq!(text, long.trim());
    assert!(find(&dom, tree, "dialog").is_some());
}

#[test]
fn prefer_readability_rejects_raw_json() {
    let mut dom = Dom::new();
    let body = xml_body(&mut dom, "<body><p>own text</p></body>");
    let algo_body = xml_body(&mut dom, "<body><p>x</p></body>");
    let (prose, json_text) = ("a".repeat(300), format!("{{{}", "a".repeat(299)));
    for focus in [trafilatura::settings::Focus::Balanced, trafilatura::settings::Focus::Recall] {
        let options = Options { focus, min_extracted_size: 250, ..options() };
        assert!(trafilatura::external::prefer_readability(&dom, body, algo_body, &prose, 100, 300, &options));
        assert!(!trafilatura::external::prefer_readability(&dom, body, algo_body, &json_text, 100, 300, &options));
    }
}

fn md_inline_cases(cases: &[(&str, &str)], set: impl Fn(&mut Args)) {
    for (body, expected) in cases {
        let result = md_inline(body, &set);
        assert_eq!(result, format!("{INTRO}\n\n{expected}"), "{body}");
    }
}

#[test]
fn markdown_blockquote() {
    md_inline_cases(
        &[
            ("<blockquote><p>One</p><p>Two</p></blockquote><p>After</p>", "> One\n>\n> Two\n\nAfter"),
            ("<blockquote>quoted</blockquote>tail", "> quoted\n\ntail"),
            (
                "<blockquote><p>Lead</p><ul><li>one</li><li>two</li></ul></blockquote><p>After</p>",
                "> Lead\n>\n> - one\n> - two\n\nAfter",
            ),
            (
                "<blockquote><p>Run</p><pre><code>a = 1\nb = 2</code></pre></blockquote><p>After</p>",
                "> Run\n>\n> ```\n> a = 1\n> b = 2\n> ```\n\nAfter",
            ),
        ],
        |_| {},
    );
}

#[test]
fn markdown_preformatted_not_quoted() {
    md_inline_cases(
        &[
            ("<pre>col1   col2\nval1   val2</pre><p>After</p>", "col1   col2\nval1   val2\n\nAfter"),
            ("<blockquote><p>Q</p><pre>col1   col2</pre></blockquote><p>After</p>", "> Q\n>\n> col1 col2\n\nAfter"),
        ],
        |_| {},
    );
}

#[test]
fn xml_preformatted_keeps_layout() {
    // a <pre> that is not code keeps its line breaks and indentation in the XML and TEI outputs (#1206)
    let cases = [
        (
            "<pre>Roses are red,\n  violets are blue.</pre>",
            "<quote rend=\"pre\">Roses are red,\n  violets are blue.</quote>",
        ),
        (
            "<pre>Roses are <b>red</b>,\n  violets are blue.</pre>",
            "<quote rend=\"pre\">Roses are <hi rend=\"#b\">red</hi>,\n  violets are blue.</quote>",
        ),
        (
            "<ul><li><pre>Roses are red,\n  violets are blue.</pre></li></ul>",
            "<quote>Roses are red, violets are blue.</quote>",
        ),
        (
            "<blockquote>Roses are red,\n  violets are blue.</blockquote>",
            "<quote>Roses are red, violets are blue.</quote>",
        ),
    ];
    for format in [Format::Xml, Format::XmlTei] {
        for (body, expected) in cases {
            let out = extract_doc(body, true, |args| {
                args.output_format = format;
                args.include_formatting = Some(true);
            })
            .unwrap();
            assert!(out.contains(expected), "{format:?} {body}: {out}");
        }
    }
}

#[test]
fn markdown_blockquote_nested() {
    assert_eq!(md("<doc><quote><p>outer</p><quote><p>inner</p></quote></quote></doc>", true), "> outer\n>\n> > inner");
}

#[test]
fn markdown_blockquote_after_spaces() {
    assert_eq!(md("<doc><p>Lead   <quote>q</quote></p></doc>", true), "Lead   \n> q");
}

#[test]
fn txt_blockquote_unmarked() {
    let result = extract_doc("<blockquote><p>One</p><p>Two</p></blockquote><p>After</p>", true, |args| {
        args.output_format = Format::Txt
    });
    assert_eq!(result, Some(format!("{INTRO}\nOne\nTwo\nAfter")));
}

#[test]
fn markdown_inline_rendering() {
    let nine_items: String = "<li>x</li>".repeat(9);
    let nine_lines: Vec<String> = (1..10).map(|i| format!("{i}. x")).collect();
    let two_digit_body = format!("<ol>{nine_items}<li>ten<ul><li>b</li></ul></li></ol>");
    let two_digit_expected = format!("{}\n10. ten\n    - b", nine_lines.join("\n"));
    let cases: Vec<(&str, &str)> = vec![
        ("<ul><li><p>x <b>bold</b> y</p></li></ul>", "- x **bold** y"),
        ("<p>a <b> x </b> b</p>", "a  **x**  b"),
        ("<p>a <i> x </i> b</p>", "a  *x*  b"),
        ("<p>a <del> x </del> b</p>", "a  ~~x~~  b"),
        ("<p>a <code> x </code> b</p>", "a  `x`  b"),
        ("<p>a <b>   </b> b</p>", "a     b"),
        ("<p>see <a href='/x'> bold link </a> ok</p>", "see  [bold link](/x)  ok"),
        ("<ol><li>one</li><li>two</li><li>three</li></ol>", "1. one\n2. two\n3. three"),
        ("<ol><li>only</li></ol>", "1. only"),
        ("<ul><li>a</li><li>b</li></ul>", "- a\n- b"),
        ("<ul><li>a<ul><li>b</li><li>c</li></ul></li><li>d</li></ul>", "- a\n  - b\n  - c\n- d"),
        ("<ul><li>a<ol><li>b</li></ol></li></ul>", "- a\n  1. b"),
        ("<ol><li>a<ol><li>b</li></ol></li><li>c</li></ol>", "1. a\n   1. b\n2. c"),
        ("<ol><li>a<ul><li>b</li></ul></li></ol>", "1. a\n   - b"),
        ("<ol start=\"3\"><li>c</li><li>d</li></ol>", "3. c\n4. d"),
        ("<ol start=\"0\"><li>z</li></ol>", "0. z"),
        ("<ol start=\"9\"><li>a<ul><li>b</li></ul></li></ol>", "9. a\n   - b"),
        ("<ol start=\"4\"><li>a<ol start=\"7\"><li>b</li></ol></li></ol>", "4. a\n   1. b"),
        ("<list rend=\"ol\" start=\"x\"><item>a</item></list>", "1. a"),
        ("<ol start=\"x\"><li>a</li></ol>", "1. a"),
        ("<ol start=\"-2\"><li>a</li></ol>", "1. a"),
        ("<ul start=\"3\"><li>a</li></ul>", "- a"),
        ("<list rend=\"ol\" start=\"5\"><item>a</item></list>", "5. a"),
        ("<ol reversed start=\"5\"><li>a</li><li>b</li></ol>", "1. a\n2. b"),
        ("<ol start=\"999999999\"><li>a</li></ol>", "999999999. a"),
        ("<ol start=\"999999999\"><li>a</li><li>b</li></ol>", "1. a\n2. b"),
        ("<ol start=\"999999999\"><div><li>a</li><li>b</li></div></ol>", "1. a\n2. b"),
        ("<ol start=\"3\">Intro<li>a</li><li>b</li></ol>", "2. Intro\n3. a\n4. b"),
        ("<ol start=\"2\">Intro<li>a</li></ol>", "1. Intro\n2. a"),
        ("<ol start=\"0\">Intro<li>a</li></ol>", "0. Intro\n1. a"),
        ("<ol>Intro<li>a</li></ol>", "1. Intro\n2. a"),
        (&two_digit_body, &two_digit_expected),
        ("<ul><li><ul><li>b</li></ul></li><li>d</li></ul>", "  - b\n- d"),
        ("<ul><li><p>a</p></li><li>b</li></ul>", "- a\n- b"),
        ("<ul><li><br/>a</li><li>b<br/>c</li></ul>", "- a\n- b\nc"),
        ("<ul><li><a href=\"/x\"></a></li><li><a href=\"/y\">b</a></li><li>c</li></ul>", "- [b](/y)\n- c"),
        (
            "<ul><li>see <a href='http://x.com'><b>bold link</b></a> here</li></ul>",
            "- see [**bold link**](http://x.com) here",
        ),
        (
            "<ul><li>see <a href='http://x.com'>link <b>bold</b></a> here</li></ul>",
            "- see [link **bold**](http://x.com) here",
        ),
        ("<p>see <a href='http://x.com'><b>bold</b></a> more</p>", "see [**bold**](http://x.com) more"),
        ("<p>text <b><i>nested</i></b> end</p>", "text ***nested*** end"),
        ("<p><b>prefix <i>italic</i></b></p>", "**prefix *italic***"),
        ("<ul><li>text <b><i>nested</i></b> end</li></ul>", "- text ***nested*** end"),
        ("<blockquote><b>bold</b> text here</blockquote>", "> **bold** text here"),
        ("<del>gone</del>", "~~gone~~"),
        ("<ul><li>text <del>struck</del> more</li></ul>", "- text ~~struck~~ more"),
        ("<blockquote>text <del>struck</del> more</blockquote>", "> text ~~struck~~ more"),
        ("<ul><li>use <code>func()</code> here</li></ul>", "- use `func()` here"),
        ("<p>before <b>bold <del>struck</del></b></p>", "before **bold ~~struck~~**"),
        ("<ol><li>Foo <em>bar</em> baz.</li></ol>", "1. Foo *bar* baz."),
        ("<blockquote><p>A <b>bold</b> word</p></blockquote>", "> A **bold** word"),
        ("<blockquote><p>see <a href='http://x.com'>link</a></p></blockquote>", "> see [link](http://x.com)"),
        ("<blockquote><p>text</p><img src='x.jpg' alt='img'/></blockquote>", "> text\n>\n> ![img](x.jpg)"),
        ("<blockquote><img src='x.jpg' alt='img'/></blockquote>", "> ![img](x.jpg)"),
        ("<ul><li><img src='/i.jpg' alt='a'></li><li>plain</li></ul>", "- ![a](/i.jpg)\n- plain"),
    ];
    md_inline_cases(&cases, |args| {
        args.include_links = true;
        args.include_images = true;
    });
}

#[test]
fn loose_text_tail_not_squished() {
    let page = r#"<!DOCTYPE html><html lang="en-us"><body><main><section>
        <p>First</p>
        This gets Squished
        <div>
            <h4>There should be a space</h4>
            <p>Another sentence</p>
            This also gets Squished
        </div>
        <div>
            <h4>Where is the space</h4>
            <p>This sentence has to be long enough. If it's long enough the duplication stops, but if it's not long enough then you'll get an extra first. This sentence has to be long enough.</p>
        </div>
    </section></main></body></html>"#;
    let result = common::extract(page, |_| {}).unwrap_or_default();
    assert!(!result.contains("SquishedThere") && !result.contains("SquishedWhere"), "{result}");
}

#[test]
fn heading_level_zero_trust() {
    let cases = [
        (Some("h1"), "# T"),
        (Some("h2"), "## T"),
        (Some("h6"), "###### T"),
        (None, "## T"),
        (Some(""), "## T"),
        (Some("h"), "## T"),
        (Some("hx"), "## T"),
        (Some("h²"), "## T"),
        (Some("h٤"), "## T"),
        (Some("h0"), "## T"),
        (Some("h9"), "## T"),
    ];
    for (rend, expected) in cases {
        let mut dom = Dom::new();
        let element = dom.element("head");
        dom.set_text(element, Some("T".to_owned()));
        if let Some(rend) = rend {
            dom.set(element, "rend", rend);
        }
        assert_eq!(trafilatura::xmlout::replace_element_text(&mut dom, element, true, false), expected, "{rend:?}");
    }
}

#[test]
fn table_nested_in_cell_pipeline() {
    let outer = "This is the outer row with plenty of text to survive readability. ".repeat(2);
    let inner = "Inner nested table cell with sufficient content for extraction. ".repeat(2);
    let doc =
        format!("<table><tr><td>{outer}</td></tr><tr><td><table><tr><td>{inner}</td></tr></table></td></tr></table>");
    let result = extract_doc(&doc, true, |args| {
        xml_format(args);
        args.include_tables = true;
    })
    .unwrap();
    assert!(result.contains(&outer.trim()[..20]) && result.contains(&inner.trim()[..20]), "{result}");
    assert_eq!(result.matches(inner.trim()).count(), 1);
}

#[test]
fn table_caption() {
    let result = table_md("<table><caption>My Caption</caption><tr><td>a</td><td>b</td></tr></table>", |_| {}).unwrap();
    assert!(result.contains("My Caption"));
    assert!(result.find("My Caption").unwrap() < result.find("| a |").unwrap());
    assert!(result.contains("|---|---|"), "{result}");
}

#[test]
fn table_caption_image_kept() {
    let words = "Article words go here and they are plentiful. ".repeat(3);
    let doc = format!(
        "<html><body><article><p>Intro {words}</p><table><caption><img src='https://e.com/c.png' alt='Chart'/> Caption words</caption><tr><td>Cell one {words}</td><td>Cell two</td></tr></table><p>Outro {words}</p></article></body></html>"
    );
    let result = common::extract(&doc, |args| {
        args.include_images = true;
        args.output_format = Format::Markdown;
        args.fast = true;
    })
    .unwrap();
    assert_eq!(result.matches("![Chart](https://e.com/c.png)").count(), 1, "{result}");
    assert_eq!(result.matches("Caption words").count(), 1);
}

#[test]
fn aria_layout_table_reclassified() {
    let options = Options { tables: true, ..options() };
    for role in ["presentation", "none"] {
        let mut dom = Dom::new();
        let doc = html_tree(
            &mut dom,
            &format!(
                "<html><body><table role=\"{role}\"><tr><td><table><tr><td>data</td></tr></table></td></tr></table></body></html>"
            ),
        );
        trafilatura::htmlprocessing::tree_cleaning(&mut dom, doc, &options);
        assert!(!dom.iter_tags(doc, &["table"]).iter().any(|table| dom.has(*table, "role")));
        assert!(!dom.iter_tags(doc, &["table"]).is_empty());
        let doc = html_tree(
            &mut dom,
            &format!("<html><body><table role=\"{role}\"><tr><td>text</td></tr></table></body></html>"),
        );
        trafilatura::htmlprocessing::tree_cleaning(&mut dom, doc, &options);
        assert!(dom.iter_tags(doc, &["table"]).is_empty(), "{role}");
    }
}

#[test]
fn sanitize_tree_th_dedup() {
    let options = Options { tables: true, ..options() };
    let mut dom = Dom::new();
    let doc = html_tree(
        &mut dom,
        "<html><body><table><tr><th>A</th><th>B</th></tr><tr><th>C</th><th>D</th></tr><tr><td>1</td><td>2</td></tr></table></body></html>",
    );
    let (tree, _) = trafilatura::external::sanitize_tree(&mut dom, doc, &options);
    let cells = dom.iter_tags(tree, &["cell"]);
    let (head, plain): (Vec<Node>, Vec<Node>) =
        cells.into_iter().partition(|cell| dom.get(*cell, "role") == Some("head"));
    assert_eq!(head.len(), 2);
    assert!(head.iter().all(|cell| matches!(dom.text(*cell), Some("A" | "B"))));
    assert!(plain.iter().all(|cell| matches!(dom.text(*cell), Some("C" | "D" | "1" | "2"))));
    // a table with no <th> at all: no head cells
    let doc = html_tree(&mut dom, "<html><body><table><tr><td>x</td></tr></table></body></html>");
    let (tree, _) = trafilatura::external::sanitize_tree(&mut dom, doc, &options);
    assert!(!dom.iter_tags(tree, &["cell"]).iter().any(|cell| dom.get(*cell, "role") == Some("head")));
}

#[test]
fn list_item_attr_whitelist() {
    let body = "<ul><li>x <img src=\"p.jpg\" class=\"c\" width=\"9\" alt=\"a\"/> <a href=\"http://x.io\" class=\"q\">lnk</a> y</li></ul>";
    let out = extract_doc(body, true, |args| {
        xml_format(args);
        args.include_links = true;
        args.include_images = true;
        args.favor_recall = true;
    })
    .unwrap();
    assert!(out.contains("<graphic src=\"p.jpg\" alt=\"a\"/>"), "{out}");
    assert!(!out.contains("class=") && !out.contains("width="));
    assert!(out.contains("<ref target=\"http://x.io\">"));
}

#[test]
fn xml_output_drops_source_attributes() {
    let paragraph = format!("<p>{}</p>", "word ".repeat(50));
    let page = format!(
        "<html><body><div>{paragraph}<ol class=\"a type=\"1\"><li>First item of the list.</li></ol>{paragraph}</div></body></html>"
    );
    let result = zero(&page, xml_format).unwrap();
    assert!(result.contains("<list rend=\"ol\">"), "{result}");
    assert!(!result.contains("class="));
}

#[test]
fn image_tail_not_duplicated() {
    let result =
        extract_doc("<ul><li>a <img src='i.jpg' alt='A'/> b</li></ul>", true, |args| args.include_images = true)
            .unwrap();
    assert!(result.ends_with("a ![A](i.jpg) b"), "{result}");
}

#[test]
fn image_in_link_tail_stays_in_place() {
    let cases = [
        (
            "<b>pre</b> <img src='a.png'/> tail",
            "<graphic src=\"a.png\"/><ref target=\"/u\"><hi rend=\"#b\">pre</hi> tail</ref>",
        ),
        (
            "<b>x <img src='a.png'/> y</b> z",
            "<graphic src=\"a.png\"/><ref target=\"/u\"><hi rend=\"#b\">x y</hi> z</ref>",
        ),
        (
            "<img src='a.png'/>mid<img src='b.png'/>end",
            "<graphic src=\"a.png\"/><graphic src=\"b.png\"/><ref target=\"/u\">midend</ref>",
        ),
    ];
    for (link, expected) in cases {
        let result = extract_doc(&format!("<p>See <a href='/u'>{link}</a> after.</p>"), true, |args| {
            xml_format(args);
            args.include_links = true;
            args.include_images = true;
            args.include_formatting = Some(true);
        })
        .unwrap();
        assert!(result.contains(expected), "{link}: {result}");
    }
}

#[test]
fn image_in_link_keeps_order() {
    let body = "<p>Intro. See <a href='/u'><img src='a.png' alt='A'/> linked words</a> after text. And <a href='/v'>plain</a> ok.</p>";
    let result = extract_doc(body, true, |args| {
        xml_format(args);
        args.include_links = true;
        args.include_images = true;
    })
    .unwrap();
    assert!(result.contains("<p>Intro. See <graphic src=\"a.png\" alt=\"A\"/><ref target=\"/u\"> linked words</ref> after text. And <ref target=\"/v\">plain</ref> ok.</p>"), "{result}");
}

#[test]
fn handle_lists_structures() {
    let cases = [
        ("Description:<item>a</item><item>b</item>", "<item>Description:</item><item>a</item><item>b</item>"),
        ("header<item>text</item>", "<item>header</item><item>text</item>"),
        ("   <item>text</item>", "<item>text</item>"),
        ("<item><p>text</p></item>", "<item><p>text</p></item>"),
        ("<item>text1<p>text2</p></item>", "<item>text1<p>text2</p></item>"),
        ("<item>text<lb/>more text</item>", "<item>text<lb/>more text</item>"),
        ("<item>text</item>tail", "<item>text tail</item>"),
        ("<item><p>text</p></item>tail", "<item><p>text</p>tail</item>"),
        ("<item><p>text</p>tail1</item>tail", "<item><p>text</p>tail1 tail</item>"),
        ("<item><p>text</p>\n</item>tail", "<item><p>text</p>tail</item>"),
        ("<item><list><item>text</item></list></item>tail", "<item><list><item>text</item></list>tail</item>"),
        (
            "<item>a<list><item>b<list><item>c</item></list></item></list></item>",
            "<item>a<list><item>b<list><item>c</item></list></item></list></item>",
        ),
    ];
    for (items, expected) in cases {
        let mut dom = Dom::new();
        let list = xml_body(&mut dom, &format!("<list>{items}</list>"));
        let handled = trafilatura::main_extractor::handle_lists(&mut dom, list, &options()).unwrap();
        assert_eq!(dom.to_xml(handled), format!("<list>{expected}</list>"), "{items:?}");
    }
}

#[test]
fn list_processing() {
    let fast = |page: &str, format: Format, set: &dyn Fn(&mut Args)| {
        zero(page, |args| {
            args.fast = true;
            args.output_format = format;
            set(args);
        })
        .unwrap()
    };
    let page =
        "<html><body><article><p>P 1</p><ul><li>Item 1</li><li>Item 2</li></ul><p>P 2</p></article></body></html>";
    assert_eq!(fast(page, Format::Txt, &|_| {}), "P 1\n- Item 1\n- Item 2\nP 2");
    let page = "<html><body><article>
<ul>
  <li>Coffee</li>
  <li>Tea
    <ul>
      <li>Black tea</li>
      <li>Green tea</li>
    </ul>
  </li>
  <li>Milk</li>
</ul>
</article></body></html>";
    let expected = "<list rend=\"ul\"><item>Coffee</item><item>Tea<list rend=\"ul\"><item>Black tea</item><item>Green tea</item></list></item><item>Milk</item></list>".replace(' ', "");
    assert!(fast(page, Format::Xml, &|_| {}).replace(['\n', ' '], "").contains(&expected));
    let page = "<html><body><article>
 <dl>
  <dt>Coffee</dt>
  <dd>Black hot drink</dd>
  <dt>Milk</dt>
  <dd>White cold drink</dd>
</dl>
</article></body></html>";
    let result = fast(page, Format::Xml, &|_| {});
    assert!(
        result.contains(
            "
    <list rend=\"dl\">
      <item rend=\"dt-1\">Coffee</item>
      <item rend=\"dd-1\">Black hot drink</item>
      <item rend=\"dt-2\">Milk</item>
      <item rend=\"dd-2\">White cold drink</item>
    </list>"
        ),
        "{result}"
    );
    // txt/markdown output: a definition follows its term without a list marker (GH #4)
    let rendered = "- Coffee\n  Black hot drink\n- Milk\n  White cold drink";
    assert!(fast(page, Format::Markdown, &|args| args.include_formatting = Some(true)).contains(rendered));
    assert!(fast(page, Format::Txt, &|_| {}).contains(rendered));
    // list items whose only content is a link are kept (GH #788)
    let page = "<html><body><article>
<p>If your eye is twitching and you do not have other symptoms, here are some common everyday causes worth knowing about.</p>
<ul>
<li><p><a href=\"https://example.org/stress\">Stress</a></p></li>
<li><p>Fatigue</p></li>
<li><p><a href=\"https://example.org/strain\">Eye strain</a></p></li>
</ul>
</article></body></html>";
    let result = fast(page, Format::Markdown, &|args| args.include_links = true);
    assert!(
        result.contains("[Stress](https://example.org/stress)")
            && result.contains("Fatigue")
            && result.contains("[Eye strain](https://example.org/strain)"),
        "{result}"
    );
}

#[test]
fn nested_list_first_item_not_duplicated() {
    let three_levels = "<ul><li>a<ul><li>b<ul><li>c</li></ul></li><li>b2</li></ul></li><li>d</li></ul>";
    assert_eq!(extract_doc(three_levels, true, |_| {}), Some(format!("{INTRO}\n- a\n  - b\n    - c\n  - b2\n- d")));
    assert!(!extract_doc(three_levels, true, xml_format).unwrap().contains("<item>b</item>"));
    let with_link =
        "<ul><li>a<ul><li>see <a href='https://example.org/x'>link</a></li><li>c</li></ul></li><li>d</li></ul>";
    assert_eq!(
        extract_doc(with_link, true, |args| args.include_links = true),
        Some(format!("{INTRO}\n- a\n  - see [link](https://example.org/x)\n  - c\n- d"))
    );
}

/// A string as Python writes it in a non-raw literal: `\n` a line feed, `\xa0` a no-break space.
fn py(text: &str) -> String {
    text.replace("\\n", "\n").replace("\\xa0", "\u{a0}")
}

#[test]
fn code_blocks() {
    let x = |page: &str, format: Format| zero(page, |args| args.output_format = format).unwrap_or_default();
    let highlightjs = py(r#"<div class="s-prose js-post-body" itemprop="text">
<p>Code:</p>
<pre class="lang-sql s-code-block"><code class="hljs language-sql">code\n
<span class="hljs-keyword">highlighted</span> more <span class="hljs-keyword">code</span>
</code></pre>
</div>"#);
    let result = x(&highlightjs, Format::Xml);
    assert!(result.contains("<code rend=\"sql\">code\n\nhighlighted more code\n</code>"), "{result}");
    assert!(!result.contains("quote"));
    let github = r#"<div class="highlight highlight-source-shell notranslate position-relative overflow-auto" dir="auto"><pre>$ pip install PyGithub</pre><div class="zeroclipboard-container position-absolute right-0 top-0">
    <clipboard-copy aria-label="Copy" class="ClipboardButton btn js-clipboard-copy m-2 p-0 tooltipped-no-delay" data-copy-feedback="Copied!" data-tooltip-direction="w" value="$ pip install PyGithub" tabindex="0" role="button" style="display: inherit;">
      <svg aria-hidden="true" height="16" viewBox="0 0 16 16" version="1.1" width="16" data-view-component="true" class="octicon octicon-copy js-clipboard-copy-icon m-2">
    <path d="M0 6.75C0 5.784.784 5 1.75 5h1.5a.75.75 0 0 1 0 1.5h-1.5a.25.25 0 0 0-.25.25v7.5c0 .138.112.25.25.25h7.5a.25.25 0 0 0 .25-.25v-1.5a.75.75 0 0 1 1.5 0v1.5A1.75 1.75 0 0 1 9.25 16h-7.5A1.75 1.75 0 0 1 0 14.25Z"></path><path d="M5 1.75C5 .784 5.784 0 6.75 0h7.5C15.216 0 16 .784 16 1.75v7.5A1.75 1.75 0 0 1 14.25 11h-7.5A1.75 1.75 0 0 1 5 9.25Zm1.75-.25a.25.25 0 0 0-.25.25v7.5c0 .138.112.25.25.25h7.5a.25.25 0 0 0 .25-.25v-7.5a.25.25 0 0 0-.25-.25Z"></path>
</svg>
      <svg aria-hidden="true" height="16" viewBox="0 0 16 16" version="1.1" width="16" data-view-component="true" class="octicon octicon-check js-clipboard-check-icon color-fg-success d-none m-2">
    <path d="M13.78 4.22a.75.75 0 0 1 0 1.06l-7.25 7.25a.75.75 0 0 1-1.06 0L2.22 9.28a.751.751 0 0 1 .018-1.042.751.751 0 0 1 1.042-.018L6 10.94l6.72-6.72a.75.75 0 0 1 1.06 0Z"></path>
</svg>
    </clipboard-copy>
  </div></div>
    "#;
    let result = x(github, Format::Xml);
    assert!(result.contains("<code>$ pip install PyGithub</code>") && !result.contains("quote"), "{result}");
    let result = x("<div><p>paragraph</p><p>here is <code>some</code> code</p></div>", Format::Xml);
    assert!(result.contains("<code>some</code>") && !result.contains("quote"));
    let w3schools = r#"<div class="w3-example"><h3>Example</h3>
<p>Create a class named Person, use the __init__() function to assign values
for name and age:</p>
<div class="w3-code notranslate pythonHigh"><span class="pythoncolor" style="color:black"><span class="pythonnumbercolor" style="color:red">
</span>  <span class="pythonkeywordcolor" style="color:mediumblue">class</span> Person:<br>&nbsp; <span class="pythonkeywordcolor" style="color:mediumblue">def</span> __init__(self, name, age):<br>&nbsp;&nbsp;&nbsp; <span class="pythonnumbercolor" style="color:red">
</span>  self.name = name<br>&nbsp;&nbsp;&nbsp; self.age = age<br><br>p1 = Person(<span class="pythonstringcolor" style="color:brown">"John"</span>, <span class="pythonnumbercolor" style="color:red">
</span>  <span class="pythonnumbercolor" style="color:red">36</span>)<br><span class="pythonnumbercolor" style="color:red">
</span>  <br><span class="pythonkeywordcolor" style="color:mediumblue">print</span>(p1.name)<br><span class="pythonkeywordcolor" style="color:mediumblue">print</span>(p1.age) </span></div>
</div>"#;
    let expected = py(r#"<code>
  class Person:<lb/>\xa0 def __init__(self, name, age):<lb/>\xa0\xa0\xa0 
  self.name = name<lb/>\xa0\xa0\xa0 self.age = age<lb/><lb/>p1 = Person("John", 
  36)<lb/>
  <lb/>print(p1.name)<lb/>print(p1.age) </code>"#);
    let result = x(w3schools, Format::Xml);
    assert!(result.contains(&expected) && !result.contains("quote"), "{result}");
    let pip = r#"<div><p>Code:</p>
<pre lang="python3"><span class="kn">import</span> <span class="nn">openai</span>
<span class="kn">from</span> <span class="nn">openai_function_call</span> <span class="kn">import</span> <span class="n">openai_function</span></pre></div>"#;
    let result = x(pip, Format::Xml);
    assert!(
        result
            .contains("<code rend=\"python3\">import openai\nfrom openai_function_call import openai_function</code>")
            && !result.contains("quote"),
        "{result}"
    );
    let medium_js = r#"<div><p>Code:</p>
    <pre class="lw lx ly lz ma nq nr ns bo nt ba bj"><span id="fe48" class="nu mo ev nr b bf nv nw l nx ny" data-selectable-paragraph=""><span class="hljs-keyword">import</span> openai_function<br><br><span class="hljs-meta">@openai_function</span></span></pre>"#;
    let result = x(medium_js, Format::Xml);
    assert!(
        result.contains("<code>import openai_function<lb/><lb/>@openai_function</code>") && !result.contains("quote"),
        "{result}"
    );
    let medium_ssr = r#"<div><p>Code:</p>
    <pre class="lw lx ly lz ma nq nr ns bo nt ba bj"><span id="fe48" class="nu mo ev nr b bf nv nw l nx ny">import openai_function<br><br>@openai_function<br>def sum(a:int, b:int):<br>  &quot;&quot;&quot;Sum description adds a + b&quot;&quot;&quot;</span></pre>"#;
    let result = x(medium_ssr, Format::Xml);
    assert!(result.contains(r#"<code>import openai_function<lb/><lb/>@openai_function<lb/>def sum(a:int, b:int):<lb/>  """Sum description adds a + b"""</code>"#) && !result.contains("quote"), "{result}");
    // Python-Markdown's codehilite extension wraps Pygments output in div.codehilite
    let codehilite = r#"<div><p>Code:</p>
<div class="codehilite"><pre><span class="kn">import</span> <span class="nn">os</span>
<span class="n">base_dir</span> <span class="o">=</span> <span class="n">os</span><span class="o">.</span><span class="n">getcwd</span><span class="p">()</span></pre></div></div>"#;
    let result = x(codehilite, Format::Xml);
    assert!(result.contains("<code>import os\nbase_dir = os.getcwd()</code>") && !result.contains("quote"), "{result}");
    assert!(x(codehilite, Format::Markdown).contains("base_dir = os.getcwd()"));
    let code_element = "<div><p>Code:</p>\n    <pre><code><span>my code</span></code></pre>";
    let result = x(code_element, Format::Xml);
    assert!(result.contains("<code>my code</code>") && !result.contains("quote"));
    // a blockquote with surrounding text or tail is no highlightjs code block
    assert!(
        x(
            "<html><body><article><blockquote>see <code>x</code> above</blockquote></article></body></html>",
            Format::Xml
        )
        .contains("<quote>")
    );
    assert!(
        x("<html><body><article><blockquote><code>x</code> tail</blockquote></article></body></html>", Format::Xml)
            .contains("<quote>")
    );
    // explicit language hints are kept and become the markdown fence info string
    let labeled =
        "<div><p>Code:</p>\n<pre><code class=\"language-python\">import os\nprint(os.getcwd())</code></pre></div>";
    assert!(x(labeled, Format::Markdown).contains("```python\nimport os\nprint(os.getcwd())\n```"));
    assert!(x(labeled, Format::Xml).contains("<code rend=\"python\">import os\nprint(os.getcwd())</code>"));
    assert!(x(labeled, Format::XmlTei).contains("<code rend=\"python\">import os\nprint(os.getcwd())</code>"));
    // the hint can also sit on the pre element
    let labeled_pre =
        "<div><p>Code:</p>\n<pre class=\"language-python\"><code>import os\nprint(os.getcwd())</code></pre></div>";
    assert!(x(labeled_pre, Format::Markdown).contains("```python\nimport os\nprint(os.getcwd())\n```"));
    // a payload with backtick runs keeps the widened fence and gains the info string
    let nested = "<div><p>Code:</p>\n<pre><code class=\"language-python\">a = 1\n```\nb = 2\n</code></pre></div>";
    assert!(x(nested, Format::Markdown).contains("````python\na = 1\n```\nb = 2\n````"));
    // no hint: bare fence, no language is invented
    let unlabeled = "<div><p>Code:</p>\n<pre><code>import os\nprint(os.getcwd())</code></pre></div>";
    assert!(x(unlabeled, Format::Markdown).contains("```\nimport os\nprint(os.getcwd())\n```"));
    assert!(x(unlabeled, Format::Xml).contains("<code>import os\nprint(os.getcwd())</code>"));
    // a language-* class comes first, lang usually names a natural language
    let hinted = "<div><p>Code:</p>\n<pre lang=\"en\"><code class=\"language-python\">import os\nprint(os.getcwd())</code></pre></div>";
    assert!(x(hinted, Format::Markdown).contains("```python\nimport os\nprint(os.getcwd())\n```"));
    // lang on a blockquote is a natural language: an embedded tweet stays a quote
    let tweet = "<div><p>Before the tweet.</p>\n<blockquote class=\"twitter-tweet\" lang=\"en\">Hello world, this is a tweet.<br>&mdash; Someone (@someone)</blockquote>\n<p>After the tweet.</p></div>";
    let result = x(tweet, Format::Xml);
    assert!(result.contains("<quote>") && !result.contains("<code"));
    assert!(!x(tweet, Format::Markdown).contains('`'));
    // both sources are checked with one pattern before a value reaches the fence line
    for markup in [
        "<pre lang=\"py\nthon\"><code>",
        "<pre class=\"language-*\"><code class=\"language-*\">",
        "<pre><code rend=\"a\nb\">",
    ] {
        let unusable = format!("<div><p>Code:</p>\n{markup}import os\nprint(os.getcwd())</code></pre></div>");
        assert!(x(&unusable, Format::Markdown).contains("```\nimport os\nprint(os.getcwd())\n```"), "{markup}");
        assert!(x(&unusable, Format::Xml).contains("<code>import os\nprint(os.getcwd())</code>"), "{markup}");
    }
    // lang stays the fallback when the class names no usable language
    let fallback = "<div><p>Code:</p>\n<pre lang=\"python\"><code class=\"language-*\">import os\nprint(os.getcwd())</code></pre></div>";
    assert!(x(fallback, Format::Markdown).contains("```python\nimport os\nprint(os.getcwd())\n```"));
    // every code element of the block carries the hint
    let doubly = "<div><p>Code:</p>\n<pre><code class=\"language-python\"><code class=\"font-mono\">import os\nprint(os.getcwd())</code></code></pre></div>";
    assert!(x(doubly, Format::Markdown).contains("```python\nimport os\nprint(os.getcwd())\n```"));
    assert!(x(doubly, Format::Xml).contains("<code rend=\"python\">import os\nprint(os.getcwd())</code>"));
}
#[test]
fn line_numbered_code_tables() {
    // code laid out as a table of line numbers and code lines becomes a code block
    let cases = [
        // Pygments linenos="table" (Sphinx, MkDocs, Hugo)
        (
            "<table class=\"highlighttable\"><tr><td class=\"linenos\"><div class=\"linenodiv\"><pre>\
             <span class=\"normal\">1</span>\n<span class=\"normal\">2</span></pre></div></td>\
             <td class=\"code\"><div class=\"highlight\"><pre><span></span><span class=\"k\">def</span> f():\n    \
             <span class=\"k\">return</span> 1\n</pre></div></td></tr></table>",
            "```\ndef f():\n    return 1\n```",
        ),
        // Crayon / Urvanov Syntax Highlighter (WordPress), one div per line
        (
            "<table class=\"crayon-table\"><tr><td class=\"crayon-nums\"><div class=\"crayon-num\">1</div>\
             <div class=\"crayon-num\">2</div></td><td class=\"urvanov-syntax-highlighter-code\"><div class=\"crayon-pre\">\
             <div class=\"crayon-line\">if x:</div><div class=\"crayon-line\">    y = 1</div></div></td></tr></table>",
            "```\nif x:\n    y = 1\n```",
        ),
        // a single line
        (
            "<table class=\"crayon-table\"><tr><td class=\"crayon-nums\"><div class=\"crayon-num\">1</div></td>\
             <td><div class=\"crayon-pre\"><div class=\"crayon-line\">apt install -y apgdiff</div></div></td></tr></table>",
            "`apt install -y apgdiff`",
        ),
        // data tables stay tables
        ("<table><tr><td>1</td><td><p>Step one</p><p>Step two</p></td></tr></table>", "| 1 |"),
        ("<table><tr><td>1</td><td>Alice</td></tr><tr><td>2</td><td>Bob</td></tr></table>", "| 2 | Bob |"),
        // superscript digits are not line numbers and must not break the extraction
        ("<table><tr><td>²</td><td><p>Note</p></td></tr></table>", "| ² | Note |"),
    ];
    let intro = format!("<p>{}</p>", "Some explanatory text about the example below. ".repeat(4));
    for (table, expected) in cases {
        let page = format!("<html><body><article>{intro}{table}{intro}</article></body></html>");
        let result = zero(&page, |args| args.output_format = Format::Markdown).unwrap();
        assert!(result.contains(expected), "{table}: {result}");
    }
}

#[test]
fn markdown_escaping() {
    assert!(md("<body><table><row><cell>a|b</cell><cell>c</cell></row></table></body>", true).contains("a\\|b"));
    assert!(md("<body><table><row><cell><hi rend=\"#b\">x|y</hi></cell></row></table></body>", true).contains("x\\|y"));
    assert!(md("<body><p><ref target=\"http://a b/c\">link</ref></p></body>", true).contains("[link](<http://a b/c>)"));
    assert!(md("<body><p><ref target=\"http://x\">a[b]c</ref></p></body>", true).contains("[a\\[b\\]c](http://x)"));
    assert!(md("<body><graphic src=\"img.png\" alt=\"a[b]c\"/></body>", true).contains("![a\\[b\\]c](img.png)"));
    assert_eq!(md("<body><p><ref>txt</ref></p></body>", true), "[txt]");
    assert_eq!(md("<body><p><ref target=\"\">txt</ref></p></body>", true), "[txt]");
    assert_eq!(md("<body><graphic alt=\"a\"/></body>", true), "![a]()");
    assert!(md("<body><p><hi rend=\"#t\">a`b</hi></p></body>", true).contains("``a`b``"));
    assert_eq!(md("<body><p><hi rend=\"#t\">`x</hi></p></body>", true), "`` `x ``");
    assert_eq!(md("<body><p><hi rend=\"#t\">x`</hi></p></body>", true), "`` x` ``");
    assert_eq!(md("<body><p><hi rend=\"#t\">`</hi></p></body>", true), "`` ` ``");
    let result = md("<body><code>a```b</code></body>", true);
    assert!(result.contains("````"));
    assert!(result.contains("a```b"));
    let result = md("<body><code rend=\"python\">a\nb</code></body>", true);
    assert!(result.contains("```python\na\nb\n```"));
    assert!(md("<body><p><del>a~~b</del></p></body>", true).contains("~~a\\~\\~b~~"));
    // del as a direct child of a table cell (no enclosing p)
    let result = zero("<html><body><table><tr><td><del>gone</del></td></tr></table></body>", |args| {
        args.output_format = Format::Markdown;
        args.include_formatting = Some(true);
    })
    .unwrap_or_default();
    assert!(!result.is_empty());
    assert!(result.contains("~~gone~~"));
    assert!(md("<body><p><del><hi rend=\"#b\">bold</hi></del></p></body>", true).contains("~~**bold**~~"));
    assert!(
        md("<body><table><row><cell><graphic src=\"img.png\" alt=\"img\"/>tail|text</cell></row></table></body>", true)
            .contains("tail\\|text")
    );
    assert!(
        md("<body><table><row><cell><hi rend=\"#b\">bold</hi>tail|pipe</cell></row></table></body>", true)
            .contains("tail\\|pipe")
    );
    let result = md("<body><table><row><cell>x \\[E=mc^2\\] y</cell></row></table></body>", true);
    assert!(!result.trim().contains("\n"));
    assert!(result.contains("$$ E=mc^2 $$"));
    assert!(
        md("<body><p><hi rend=\"#b\"><ref target=\"http://x.com\">link</ref></hi></p></body>", true)
            .contains("**[link](http://x.com)**")
    );
    assert_eq!(
        md("<body><p><hi rend=\"#b\">x <graphic src=\"i.jpg\" alt=\"A\"/> y</hi></p></body>", true),
        "**x ![A](i.jpg) y**"
    );
    assert_eq!(
        md("<body><p><del>x <graphic src=\"i.jpg\" alt=\"A\"/> y</del></p></body>", true),
        "~~x ![A](i.jpg) y~~"
    );
}

#[test]
fn markdown_asterisk_escaping() {
    assert_eq!(
        md("<body><p>This *should* not be italic and 3*4=12</p></body>", true),
        "This \\*should\\* not be italic and 3\\*4=12"
    );
    assert_eq!(
        md("<body><p><hi rend=\"#b\">bold</hi> and *literal* asterisks</p></body>", true),
        "**bold** and \\*literal\\* asterisks"
    );
    assert_eq!(md("<body><head rend=\"h2\">Title *with* asterisk</head></body>", true), "## Title \\*with\\* asterisk");
    assert_eq!(md("<body><list><item>list item *text*</item></list></body>", true), "- list item \\*text\\*");
    assert!(md("<body><table><row><cell>a*b|c</cell></row></table></body>", true).contains("a\\*b\\|c"));
    assert!(
        md("<body><p><ref target=\"http://x.com\">link *text*</ref></p></body>", true)
            .contains("[link \\*text\\*](http://x.com)")
    );
    assert!(md("<body><graphic src=\"i.png\" alt=\"a*b\"/></body>", true).contains("![a\\*b](i.png)"));
    assert_eq!(md("<body><p><del>a*b</del></p></body>", true), "~~a\\*b~~");
    assert_eq!(
        md("<body><p><ref target=\"http://x.com\"><hi rend=\"#b\">bold link</hi></ref></p></body>", true),
        "[**bold link**](http://x.com)"
    );
    assert_eq!(md("<body><code>a * b</code></body>", true), "`a * b`");
    assert_eq!(md("<body><p><hi rend=\"#t\">a*b</hi></p></body>", true), "`a*b`");
    assert_eq!(md("<body><p>*** section break ***</p></body>", true), "\\*\\*\\* section break \\*\\*\\*");
    assert_eq!(md("<body><p>**not bold**</p></body>", true), "\\*\\*not bold\\*\\*");
    assert_eq!(md("<body><p>*<hi rend=\"#i\">x</hi></p></body>", true), "\\**x*");
    assert_eq!(md("<body><p><hi rend=\"#i\">*x</hi></p></body>", true), "*\\*x*");
    assert_eq!(md("<body><p><hi rend=\"#i\">x</hi>*</p></body>", true), "*x*\\*");
    assert_eq!(md("<body><p><hi rend=\"#i\">x*</hi></p></body>", true), "*x\\**");
    assert_eq!(md("<body><p><hi rend=\"#i\">*x*</hi></p></body>", true), "*\\*x\\**");
    assert_eq!(md("<body><p>*<hi rend=\"#i\">x</hi>*</p></body>", true), "\\**x*\\*");
    assert_eq!(md("<body><p><hi rend=\"#i\">**x**</hi></p></body>", true), "*\\*\\*x\\*\\**");
    assert_eq!(md("<body><p>**<hi rend=\"#i\">x</hi>**</p></body>", true), "\\*\\**x*\\*\\*");
    assert_eq!(md("<body><p>*<hi rend=\"#b\">x</hi></p></body>", true), "\\***x**");
    assert_eq!(md("<body><p><hi rend=\"#b\">*x</hi></p></body>", true), "**\\*x**");
    assert_eq!(md("<body><p><hi rend=\"#b\">x</hi>*</p></body>", true), "**x**\\*");
    assert_eq!(md("<body><p><hi rend=\"#b\">x*</hi></p></body>", true), "**x\\***");
    assert_eq!(md("<body><p><hi rend=\"#b\">*x*</hi></p></body>", true), "**\\*x\\***");
    assert_eq!(md("<body><p>*<hi rend=\"#b\">x</hi>*</p></body>", true), "\\***x**\\*");
    assert_eq!(md("<body><p><hi rend=\"#b\">**x**</hi></p></body>", true), "**\\*\\*x\\*\\***");
    assert_eq!(md("<body><p>**<hi rend=\"#b\">x</hi>**</p></body>", true), "\\*\\***x**\\*\\*");
    assert_eq!(md("<body><p>Edge case: a\\*b</p></body>", true), "Edge case: a\\\\\\*b");
    assert_eq!(md("<body><p>This *stays* as-is</p></body>", false), "This *stays* as-is");
}

#[test]
fn markdown_special_char_escaping() {
    assert_eq!(
        md("<body><p>a_b_c and `code` and [bracket] and &lt;tag&gt; text</p></body>", true),
        "a\\_b\\_c and \\`code\\` and \\[bracket\\] and \\<tag> text"
    );
    assert_eq!(md("<body><p>~single~ tilde</p></body>", true), "\\~single\\~ tilde");
    assert_eq!(md("<body><p># not a heading</p></body>", true), "\\# not a heading");
    assert_eq!(md("<body><p>&gt; not a quote</p></body>", true), "\\> not a quote");
    assert_eq!(md("<body><p>- not a list</p></body>", true), "\\- not a list");
    assert_eq!(md("<body><p>+ not a list</p></body>", true), "\\+ not a list");
    assert_eq!(md("<body><p>1. not a list</p></body>", true), "1\\. not a list");
    assert_eq!(md("<body><p>1) not a list</p></body>", true), "1\\) not a list");
    assert_eq!(
        md("<body><p>mid-line - and 3.14 and 100% and word) stay put</p></body>", true),
        "mid-line - and 3.14 and 100% and word) stay put"
    );
    assert_eq!(md("<body><list><item>- nested looking</item></list></body>", true), "- \\- nested looking");
    assert_eq!(
        md("<body><list rend=\"ol\"><item>2. nested ordered looking</item></list></body>", true),
        "1. 2\\. nested ordered looking"
    );
    assert_eq!(
        md("<body><quote>&gt; quoted text with - marker</quote></body>", true),
        "> \\> quoted text with - marker"
    );
    assert_eq!(
        md("<body><head rend=\"h2\"># nested hash in heading</head></body>", true),
        "## # nested hash in heading"
    );
    assert!(
        md("<body><table><row><cell>- looks like a list</cell></row></table></body>", true)
            .contains("| - looks like a list |")
    );
    assert_eq!(
        md(
            "<body><p>quote &quot; apostrophe ' paren ( ) percent % dollar $ at @ caret ^ eq = brace { } colon : semi ; comma , bang !</p></body>",
            true
        ),
        "quote \" apostrophe ' paren ( ) percent % dollar $ at @ caret ^ eq = brace { } colon : semi ; comma , bang !"
    );
    assert_eq!(md("<body><p>! not an image on its own</p></body>", true), "! not an image on its own");
    assert_eq!(md("<body><code>a_b`c[d]e&lt;f&gt;</code></body>", true), "``a_b`c[d]e<f>``");
    assert_eq!(md("<body><p><hi rend=\"#t\">a_b`c</hi></p></body>", true), "``a_b`c``");
    assert_eq!(
        md("<body><p><ref target=\"http://x.com\">![img]-like text</ref></p></body>", true),
        "[!\\[img\\]-like text](http://x.com)"
    );
    assert_eq!(md("<body><p>Edge case: a\\_b</p></body>", true), "Edge case: a\\\\\\_b");
    assert_eq!(
        md("<body><p>This _stays_ as-is with `code` [b] &lt;tag&gt;</p></body>", false),
        "This _stays_ as-is with `code` [b] <tag>"
    );
}

/// An XML snippet as text (Markdown with formatting), not stripped.
fn xml_text(body: &str, include_formatting: bool) -> String {
    let mut dom = Dom::new();
    let tree = xml_body(&mut dom, body);
    trafilatura::xmlout::xml_to_text(&mut dom, Some(tree), include_formatting)
}

#[test]
fn markdown_link_code_brackets() {
    assert_eq!(
        md("<body><p><ref target=\"http://x.com\"><code>a[b]c</code></ref></p></body>", true),
        "[`a[b]c`](http://x.com)"
    );
    assert_eq!(
        md("<body><p><ref target=\"http://x.com\"><code>a]b</code></ref></p></body>", true),
        "[`a]b`](http://x.com)"
    );
    assert_eq!(
        md("<body><p><ref target=\"http://x.com\"><hi rend=\"#t\">x[0]</hi></ref></p></body>", true),
        "[`x[0]`](http://x.com)"
    );
    assert_eq!(
        md("<body><p><ref target=\"http://x.com\"><code>a`b[1]</code></ref></p></body>", true),
        "[``a`b[1]``](http://x.com)"
    );
    assert_eq!(
        md("<body><p><ref target=\"http://x.com\">f <code>a]b</code> [q]</ref></p></body>", true),
        "[f `a]b` \\[q\\]](http://x.com)"
    );
}

#[test]
fn math_conversion() {
    assert_eq!(md("<body><p>\\(x^2\\)</p></body>", true), "$x^2$");
    assert_eq!(md("<body><p>regex \\( open</p></body>", true), "regex \\( open");
    assert!(xml_text("<body><code>prefix\n\\[E=mc^2\\]\nsuffix</code></body>", true).contains("\\[E=mc^2\\]"));
    assert!(xml_text("<body><p>use <hi rend=\"#t\">a\\(x\\)b</hi> here</p></body>", true).contains("`a\\(x\\)b`"));
    assert!(xml_text("<body><p><code>k</code> then \\(t\\) end</p></body>", true).contains("`k` then $t$ end"));
}

#[test]
fn math_is_not_commonmark_escaped() {
    assert_eq!(md("<body><p>we write \\(a_1 &lt; a_2\\) here</p></body>", true), "we write $a_1 < a_2$ here");
    assert_eq!(
        md("<body><p>\\[ x_i = \\sum_j A_{ij} y_j^* \\]</p></body>", true),
        "$$\nx_i = \\sum_j A_{ij} y_j^*\n$$"
    );
    assert_eq!(md("<body><p>\\(\\left[u_0\\right]\\)</p></body>", true), "$\\left[u_0\\right]$");
    assert_eq!(
        md("<body><p>file_one has \\(n_1\\) rows in dir_two</p></body>", true),
        "file\\_one has $n_1$ rows in dir\\_two"
    );
    assert_eq!(md("<body><p>regex \\( a_b open</p></body>", true), "regex \\( a\\_b open");
}

#[test]
fn dollar_math_is_not_commonmark_escaped() {
    assert_eq!(md("<body><p>follows $V_i = B V^h$ here</p></body>", true), "follows $V_i = B V^h$ here");
    assert_eq!(md("<body><p>rate $k_{on}$ and $x_i^2$</p></body>", true), "rate $k_{on}$ and $x_i^2$");
    assert_eq!(md("<body><p>$$x_i = \\sum_j A_{ij} y_j^*$$</p></body>", true), "$$x_i = \\sum_j A_{ij} y_j^*$$");
    assert_eq!(md("<body><p>$$\na_1 &lt; a_2\n$$</p></body>", true), "$$\na_1 < a_2\n$$");
    assert_eq!(md("<body><p>file_one has $n_1$ rows</p></body>", true), "file\\_one has $n_1$ rows");
    assert_eq!(md("<body><p>from $5 to $10_000</p></body>", true), "from $5 to $10\\_000");
    assert_eq!(md("<body><p>from $1_000-$2_000</p></body>", true), "from $1\\_000-$2\\_000");
    assert_eq!(md("<body><p>set $user_name and $host</p></body>", true), "set $user\\_name and $host");
    assert_eq!(md("<body><p>a $ b_c $ d</p></body>", true), "a $ b\\_c $ d");
    assert_eq!(md("<body><p>\\$a_b$</p></body>", true), "\\$a\\_b$");
    assert_eq!(
        md("<body><p>set $env:MY_PATH = \"$(pwd)/bin\"</p></body>", true),
        "set $env:MY\\_PATH = \"$(pwd)/bin\""
    );
    assert_eq!(md("<body><p>export PATH=$HOME/my_bin:$PATH</p></body>", true), "export PATH=$HOME/my\\_bin:$PATH");
    assert_eq!(md("<body><p>echo $my_dir/${file_name}</p></body>", true), "echo $my\\_dir/${file\\_name}");
    // end to end, as reported in #986
    let doc = "<html><body><article><p>The measured response follows $V_i = B V^h$. Each parameter is estimated from independent measurements to describe the observed biological process and its quantitative response, reported here together with the methods and results.</p></article></body></html>";
    let result = zero(doc, |args| {
        args.output_format = Format::Markdown;
        args.include_formatting = Some(true);
    })
    .unwrap();
    assert!(result.contains("$V_i = B V^h$"), "{result}");
}

#[test]
fn xmltotxt_decodes_text_but_preserves_urls() {
    let target = "https://example.org/?region=us&section=2&times=3&literal=&copy;";
    let escaped = target.replace('&', "&amp;");
    for include_formatting in [false, true] {
        let body = format!(
            "<body><p>It&amp;rsquo;s <ref target=\"{escaped}\">AT&amp;amp;T</ref> &amp;#169; &amp;#xA9; &amp;lt;tag&amp;gt; &amp;notanentity;.</p><graphic src=\"{escaped}\" title=\"It&amp;rsquo;s\" alt=\"AT&amp;amp;T\"/></body>"
        );
        let mut dom = Dom::new();
        let tree = xml_body(&mut dom, &body);
        let before = dom.to_xml(tree);
        let tag = if include_formatting { "\\<tag>" } else { "<tag>" };
        let separator = if include_formatting { "\n\n" } else { "\n" };
        let expected = format!("It’s [AT&T]({target}) © © {tag} &notanentity;.{separator}![It’s AT&T]({target})");
        assert_eq!(trafilatura::xmlout::xml_to_text(&mut dom, Some(tree), include_formatting).trim(), expected);
        assert_eq!(dom.to_xml(tree), before);
    }
}

#[test]
fn xmltotxt_no_mutation() {
    let mut dom = Dom::new();
    let tree = xml_body(&mut dom, "<body><p>formula \\(x\\) <hi rend=\"#b\"><hi rend=\"#i\">y</hi></hi></p></body>");
    let before = dom.to_xml(tree);
    let out = trafilatura::xmlout::xml_to_text(&mut dom, Some(tree), true);
    assert!(out.contains("$x$") && out.contains("***y***"), "{out}");
    assert_eq!(dom.to_xml(tree), before);
}

#[test]
fn ordered_list_numbering() {
    // the fork also counts sibling scans through an lxml element class; the numbers come from
    // one pass over each list here, which the output below checks
    for include_formatting in [true, false] {
        for nested in [true, false] {
            let size = 100;
            let items: String = (0..size).map(|i| format!("<item>Entry {i}</item>")).collect();
            let mut source = format!("<body><list rend=\"ol\">{items}</list></body>");
            if nested {
                source = source.replace(
                    "Entry 99</item>",
                    "Entry 99<list rend=\"ol\"><item>Nested entry</item></list>after nested</item>",
                );
            }
            let mut dom = Dom::new();
            let tree = xml_body(&mut dom, &source);
            let before = dom.to_xml(tree);
            let result = trafilatura::xmlout::xml_to_text(&mut dom, Some(tree), include_formatting);
            let mut expected: Vec<String> = (0..size)
                .map(|i| if include_formatting { format!("{}. Entry {i}", i + 1) } else { format!("- Entry {i}") })
                .collect();
            if nested {
                if include_formatting {
                    expected.extend(["     1. Nested entry".to_owned(), String::new(), "     after nested".to_owned()]);
                } else {
                    expected.extend(["  - Nested entry".to_owned(), "after nested".to_owned()]);
                }
            }
            let lines: Vec<&str> = result.trim().lines().collect();
            assert_eq!(lines, expected, "formatting={include_formatting} nested={nested}");
            assert_eq!(dom.to_xml(tree), before);
        }
    }
}

#[test]
fn ordered_list_numbers_ignore_non_item_children() {
    let body = "<body><list rend=\"ol\"><item>Outer<list rend=\"ol\"><item>First</item><list rend=\"ol\"><list rend=\"ol\"><item>Nested</item></list>after</list></list></item></list></body>";
    assert_eq!(xml_text(body, true), "1. Outer\n   1. First\n   1. Nested\n\n      after\n");
}
#[test]
fn heading_inline_formatting() {
    assert_eq!(md("<body><head rend=\"h2\"><hi rend=\"#b\">B</hi> text</head></body>", true), "## **B** text");
    assert_eq!(md("<body><head rend=\"h2\"><hi rend=\"#b\">B</hi></head></body>", true), "## **B**");
    assert_eq!(md("<body><head rend=\"h3\"><hi rend=\"#i\">I</hi> rest</head></body>", true), "### *I* rest");
    assert_eq!(md("<body><head><hi rend=\"#b\">B</hi> t</head></body>", true), "## **B** t");
    assert_eq!(md("<body><head rend=\"h2\">x <hi rend=\"#b\">B</hi></head></body>", true), "## x **B**");
    assert_eq!(md("<body><head rend=\"h2\">plain</head></body>", true), "## plain");
    assert_eq!(
        md("<body><table><row><cell><head rend=\"h3\"><hi rend=\"#b\">H</hi></head></cell></row></table></body>", true),
        "| **H** |"
    );
}

#[test]
fn math_recovery() {
    let options = Options { tables: true, ..options() };
    let clean = |html: &str| {
        let mut dom = Dom::new();
        let tree = html_tree(&mut dom, html);
        let cleaned = trafilatura::htmlprocessing::tree_cleaning(&mut dom, tree, &options);
        dom.to_xml(cleaned)
    };
    // the annotation holds the original LaTeX and takes precedence over alttext
    let result = clean(
        "<html><body><p>a <math alttext=\"rendered\"><semantics><annotation encoding=\"application/x-tex\">x^2</annotation></semantics></math> b</p></body></html>",
    );
    assert!(result.contains("\\(x^2\\)") && !result.contains("rendered"), "{result}");
    // alttext when there is no LaTeX annotation
    assert!(
        clean("<html><body><p>a <math alttext=\"y_1\"><mi>y</mi></math> b</p></body></html>").contains("\\(y_1\\)")
    );
    // display="block" gives block delimiters
    assert!(
        clean("<html><body><p><math display=\"block\" alttext=\"z\"><mi>z</mi></math></p></body></html>")
            .contains("\\[z\\]")
    );
    // nothing to recover: the element is dropped
    let result = clean("<html><body><p>a <math><mi>q</mi></math> b</p></body></html>");
    assert!(!result.contains("math") && !result.contains('q'), "{result}");
    // the tail of the formula survives alongside the recovered source
    assert!(
        clean("<html><body><p><math alttext=\"u\"><mi>u</mi></math> tail</p></body></html>").contains("\\(u\\) tail")
    );
    // a formula in a table cell is no longer silently emptied
    let result = clean(
        "<html><body><table><tr><td>name</td><td><math alttext=\"1.33\\times 10^{-4}\"><mi>v</mi></math></td></tr></table></body></html>",
    );
    assert!(result.contains("1.33\\times 10^{-4}"), "{result}");
    // end to end: Markdown renders the recovered formula as $...$
    let doc = "<html><body><article><p>Some introductory prose that is long enough to be retained here.</p><p>The error was <math alttext=\"1.33\\times 10^{-4}\"><semantics><annotation encoding=\"application/x-tex\">1.33\\times 10^{-4}</annotation></semantics></math> overall.</p></article></body></html>";
    assert!(zero(doc, |args| args.output_format = Format::Markdown).unwrap().contains("$1.33\\times 10^{-4}$"));
}

#[test]
fn inline_edge_cases() {
    // <lb/> inside an inline element renders as a line break
    assert!(xml_text("<body><p><hi rend=\"#b\">A<lb/>B</hi></p></body>", true).contains("**A\nB**"));
    // a structural tag nested inside an inline one carries its text through
    assert!(xml_text("<body><p><hi rend=\"#b\"><span>carried</span></hi></p></body>", true).contains("**carried**"));
    // redundant nested emphasis is collapsed
    assert_eq!(xml_text("<body><p><hi rend=\"#b\"><hi rend=\"#b\">x</hi></hi></p></body>", true).trim(), "**x**");
}

#[test]
fn mixed_content_extraction() {
    let page = "<html><body><p>Text here</p><img src=\"img.jpg\"/><video src=\"video.mp4\"/></body></html>";
    assert_eq!(zero(page, |args| args.fast = false).as_deref(), Some("Text here"));
}

#[test]
fn nonstd_html_entities() {
    let page = "<html><body><p>Text &customentity; more text</p></body></html>";
    assert_eq!(zero(page, |args| args.fast = false).as_deref(), Some("Text &customentity; more text"));
}

#[test]
fn large_doc_performance() {
    let page = format!("<html><body>{}</body></html>", "<p>Sample text</p>".repeat(10000));
    let started = std::time::Instant::now();
    let _ = zero(&page, |args| args.fast = false);
    assert!(started.elapsed().as_secs_f64() < 5.0, "large document performance issue: {:?}", started.elapsed());
}

#[test]
#[cfg(feature = "langid")]
fn lang_detection() {
    for (html, expected) in [
        ("<html><body><p>Texto en español</p></body></html>", "es"),
        ("<html><body><p>Texte en français</p></body></html>", "fr"),
    ] {
        let result = zero(html, |args| args.fast = false).unwrap();
        assert_eq!(trafilatura::utils::language_classifier(&result, "").as_deref(), Some(expected));
    }
}

#[test]
fn config_loading() {
    assert!(Config::from_file("/bogus-dir/bogus-file.txt").is_err());
    let settings = format!("{RESOURCES_DIR}/newsettings.cfg");
    assert!(Config::from_file(&settings).is_ok());
    // the settings file is applied
    let page = "<html><body><article><p>Short paragraph of content here.</p></article></body></html>";
    assert!(common::extract(page, |_| {}).is_some());
    assert!(common::extract(page, |args| args.config = Some(Config::from_file(&settings).unwrap())).is_none());
    assert!(with_metadata(page, |args| args.config = Some(Config::from_file(&settings).unwrap())).is_none());
    assert!(common::extract(page, |args| args.config = Some(new_config())).is_none());
    // a partial settings file: the defaults are seeded, its keys override them
    let dir = std::env::temp_dir().join(format!("trafilatura-config-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let partial = dir.join("partial.cfg");
    std::fs::write(&partial, "[DEFAULT]\nMIN_EXTRACTED_SIZE = 9999\n").unwrap();
    let options = Options::with_config(Config::from_file(&partial).unwrap());
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(options.min_extracted_size, 9999);
    assert_eq!(options.min_output_size as i64, Config::default().get_int("MIN_OUTPUT_SIZE").unwrap());
}

#[test]
fn settings_element_lists() {
    let page = "<html><body><div><p>Alpha paragraph number one with more than enough length to be considered real body content.</p><blockquote>Quoted block of text which is normally retained within the trafilatura extraction output.</blockquote><p>Beta paragraph number two also with more than enough length to be treated as real body content.</p><p>Gamma paragraph number three providing extra padding for the document body content section here.</p><p>Delta paragraph number four keeping the extracted text comfortably above the minimum size limit.</p></div></body></html>";
    let fast = Options { fast: true, ..Options::default() };
    assert!(trafilatura::extract(page, &fast, &[], None).unwrap().contains("Quoted block"));
    // the cleaned elements are the caller's to change: the element and its content go
    let mut cleaned = fast.clone();
    cleaned.cleaned_tags.push("blockquote".to_owned());
    assert!(!trafilatura::extract(page, &cleaned, &[], None).unwrap().contains("Quoted block"));
    assert!(trafilatura::extract(page, &fast, &[], None).unwrap().contains("Quoted block"));
    // taking form out keeps widget forms
    let article = format!("<p>{}</p>", "This is the actual article body with enough text to be extracted. ".repeat(4));
    let with_widget = format!(
        "<html><body><div>{article}</div><form><p>Search this site</p><input type=\"text\"/></form></body></html>"
    );
    let mut no_form = Options::with_config(zero_config());
    no_form.cleaned_tags.retain(|tag| tag != "form");
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, &with_widget).unwrap();
    let cleaned_tree = trafilatura::htmlprocessing::tree_cleaning(&mut dom, tree, &no_form);
    assert!(dom.text_content(cleaned_tree).contains("Search this site"));
}

#[test]
fn is_probably_readerable() {
    use trafilatura::readability::{ReaderableOptions, is_probably_readerable};
    let mut dom = Dom::new();
    // no page: not readerable
    assert!(load_html(&mut dom, "ABC").is_none());
    let very_small = "hello there";
    let small = "hello there ".repeat(11);
    let large = "hello there ".repeat(12);
    let very_large = "hello there ".repeat(50);
    let linebreaks = format!("{large} <br>").repeat(10);
    let mut doc = |html: String| load_html(&mut dom, &html).unwrap();
    let docs = [
        doc(format!("<html><p id='main'>{very_small}</p></html>")),
        doc(format!("<html><p id='main'>{small}</p></html>")),
        doc(format!("<html><p id='main'>{large}</p></html>")),
        doc(format!("<html><p id='main'>{very_large}</p></html>")),
    ];
    let likely = doc(format!(
        "<html><p id='main' class='header'>{very_large}</p><p id='header' class='article'>{very_large}</p><p id='footer' class='body'>{very_large}</p></html>"
    ));
    let unlikely = doc(format!("<html><p id='header'>{very_large}</p><p class='footer'>{very_large}</p></html>"));
    let visible = doc(format!(
        "<html><p id='main' style='display: block'>{very_large}</p><p id='main'>{very_large}</p><p id='main' aria-hidden='false'>{very_large}</p></html>"
    ));
    let invisible = doc(format!(
        "<html><p id='main' style='display: none'>{very_large}</p><p id='main' hidden>{very_large}</p><p id='main' aria-hidden='true'>{very_large}</p></html>"
    ));
    let with_linebreaks = doc(format!("<html><div>{}</div></html>", linebreaks.repeat(10)));
    let without_linebreaks = doc(format!("<html><div>{}</div></html>", large.repeat(10)));
    let upper_footer = doc(format!("<html><p class='FOOTER'>{very_large}</p></html>"));
    let mozilla = doc(resource("mozilla.org.firefox.developer.html"));
    let default = ReaderableOptions::default();
    for (length, score, expected) in [
        (None, None, [false, false, false, true]),
        (Some(120), Some(0.0), [false, true, true, true]),
        (Some(200), Some(0.0), [false, false, false, true]),
        (Some(0), Some(4.0), [false, true, true, true]),
        (Some(0), Some(11.5), [false, false, true, true]),
    ] {
        let options = ReaderableOptions {
            min_content_length: length.unwrap_or(default.min_content_length),
            min_score: score.unwrap_or(default.min_score),
            ..ReaderableOptions::default()
        };
        let found = docs.map(|tree| is_probably_readerable(&dom, tree, &options));
        assert_eq!(found, expected, "{length:?} {score:?}");
    }
    // id and class attributes are checked
    assert!(is_probably_readerable(&dom, likely, &default));
    assert!(!is_probably_readerable(&dom, unlikely, &default));
    assert!(!is_probably_readerable(&dom, upper_footer, &default));
    // line breaks in div elements count
    assert!(is_probably_readerable(&dom, with_linebreaks, &default));
    assert!(!is_probably_readerable(&dom, without_linebreaks, &default));
    // a visibility checker given is used
    for shown in [false, true] {
        let calls = std::cell::Cell::new(0);
        let checker = |_: &Dom, _: Node| {
            calls.set(calls.get() + 1);
            shown
        };
        let options = ReaderableOptions { visibility_checker: &checker, ..ReaderableOptions::default() };
        assert_eq!(is_probably_readerable(&dom, docs[3], &options), shown);
        assert!(calls.get() > 0);
    }
    // the default visibility checker
    assert!(is_probably_readerable(&dom, visible, &default));
    assert!(!is_probably_readerable(&dom, invisible, &default));
    // mozilla/readability's test page mozilla-2
    assert!(!is_probably_readerable(&dom, mozilla, &default));
}

fn html_of_xml(xml: &str) -> String {
    let mut dom = Dom::new();
    let tree = xml_body(&mut dom, xml);
    let html = trafilatura::xmlout::convert_to_html(&mut dom, tree);
    dom.to_xml(html)
}

#[test]
fn html_conversion() {
    let xml = "<xml>
    <list>
        <item>Item 1</item>
        <item>Item 2</item>
    </list>
    <p>Text</p>
    <head rend=\"h1\">Heading 1</head>
    <head rend=\"h2\">Heading 2</head>
    <head>No attribute</head>
    <hi rend=\"#i\">Italic</hi>
    <hi rend=\"#b\">Bold</hi>
    <hi>No rend</hi>
    <ref target=\"https://example.com\">Link</ref>
    <ref>No href</ref>
</xml>";
    assert_eq!(
        html_of_xml(xml),
        "<html><body>
    <ul>
        <li>Item 1</li>
        <li>Item 2</li>
    </ul>
    <p>Text</p>
    <h1>Heading 1</h1>
    <h2>Heading 2</h2>
    <h3>No attribute</h3>
    <i>Italic</i>
    <strong>Bold</strong>
    <i>No rend</i>
    <a href=\"https://example.com\">Link</a>
    <a href=\"\">No href</a>
</body></html>"
    );
    let html = |page: &str, set: &dyn Fn(&mut Args)| {
        zero(page, |args| {
            args.output_format = Format::Html;
            set(args);
        })
        .unwrap()
    };
    assert_eq!(
        html("<html><body><article><h1>Title</h1><p>Text.</p></article></body></html>", &|_| {}),
        "<html>\n  <body>\n    <h1>Title</h1>\n    <p>Text.</p>\n  </body>\n</html>"
    );
    let language = if LANGID { "\n    <meta name=\"language\" content=\"ext\"/>" } else { "" };
    assert_eq!(
        html("<html><body><article><h1>Title 1</h1><p>Text.</p></article></body></html>", &|args| args.with_metadata =
            true),
        format!(
            "<html>\n  <head>\n    <meta name=\"title\" content=\"Title 1\"/>\n    <meta name=\"fingerprint\" content=\"f6fd180b8fbe3670\"/>{language}\n    <meta name=\"filedate\" content=\"{}\"/>\n  </head>\n  <body>\n    <h1>Title 1</h1>\n    <p>Text.</p>\n  </body>\n</html>",
            today()
        )
    );
    // list-valued metadata (tags, categories) is joined as in the XML output
    let page = "<html><head><meta name=\"keywords\" content=\"k1\"/><meta property=\"article:tag\" content=\"k2\"/></head><body><article><h1>Title 1</h1><p>Text.</p></article></body></html>";
    assert!(html(page, &|args| args.with_metadata = true).contains("<meta name=\"tags\" content=\"k1;k2\"/>"));
    // regression #819/#777: row->tr, head cell->th, plain cell->td, span/role dropped
    let table = "<body><table><row span=\"3\"><cell role=\"head\">Name</cell><cell role=\"head\">Phone</cell></row><row span=\"3\"><cell>Jane</cell><cell>p1</cell><cell>p2</cell></row></table></body>";
    assert_eq!(
        html_of_xml(table),
        "<html><body><table><tr><th>Name</th><th>Phone</th></tr><tr><td>Jane</td><td>p1</td><td>p2</td></tr></table></body></html>"
    );
    // the internal <graphic> becomes <img>, keeping src/alt/title
    assert_eq!(
        html_of_xml("<body><graphic src=\"a.jpg\" alt=\"cap\" title=\"t\"/></body>"),
        "<html><body><img src=\"a.jpg\" alt=\"cap\" title=\"t\"/></body></html>"
    );
    let out = html(
        "<html><body><article><p>Body text here.</p><img src=\"pic.jpg\" alt=\"a\"/></article></body></html>",
        &|args| args.include_images = true,
    );
    assert!(out.contains("<img src=\"pic.jpg\" alt=\"a\"/>") && !out.contains("<graphic"), "{out}");
    // ordered lists stay ordered
    assert_eq!(
        html_of_xml("<body><list rend=\"ol\"><item>a</item></list><list rend=\"ul\"><item>b</item></list></body>"),
        "<html><body><ol><li>a</li></ol><ul><li>b</li></ul></body></html>"
    );
    let out = html(
        "<html><body><article><p>Body text here.</p><ol><li>first</li><li>second</li></ol></article></body></html>",
        &|_| {},
    );
    assert!(out.contains("<ol>\n      <li>first</li>\n      <li>second</li>\n    </ol>"), "{out}");
    // the start number of an ordered list is kept in XML and HTML, not in TEI
    let in_format = |doc: &str, format: Format| {
        common::extract(doc, |args| {
            args.config = Some(zero_config());
            args.output_format = format;
        })
        .unwrap()
    };
    let doc = "<html><body><article><p>Body text here.</p><ol start=\"3\"><li>third</li><li>fourth</li></ol></article></body></html>";
    assert!(in_format(doc, Format::Xml).contains("<list rend=\"ol\" start=\"3\">"));
    assert!(in_format(doc, Format::Html).contains("<ol start=\"3\">"));
    assert!(in_format(doc, Format::Markdown).contains("3. third\n4. fourth"));
    let tei = in_format(doc, Format::XmlTei);
    assert!(tei.contains("<list rend=\"ol\">") && !tei.contains("start="), "{tei}");
    // a nested start is kept in XML and HTML, Markdown restarts at 1
    let doc = "<html><body><article><p>Body text here.</p><ol start=\"4\"><li>a<ol start=\"7\"><li>b</li></ol></li></ol></article></body></html>";
    assert!(in_format(doc, Format::Xml).contains("<list rend=\"ol\" start=\"7\">"));
    assert!(in_format(doc, Format::Html).contains("<ol start=\"7\">"));
    assert!(in_format(doc, Format::Markdown).contains("4. a\n   1. b"));
    // a raw <list> keeps a valid start
    let doc = "<html><body><article><p>Body text here.</p><list rend=\"ol\" start=\"5\"><item>a</item></list></article></body></html>";
    assert!(in_format(doc, Format::Xml).contains("<list rend=\"ol\" start=\"5\">"));
    assert!(in_format(doc, Format::Html).contains("<ol start=\"5\">"));
}

#[test]
fn ordered_list_start_from_fallback() {
    // the start number is validated for lists coming from readability too; an empty main
    // extraction (the fork patches extract_content, here the content stage) lets it win
    let items: String =
        (0..4).map(|i| format!("<li>Item number {i} with enough words to count as real text.</li>")).collect();
    let run = |doc: &str, format: Format| {
        let mut args = Args { config: Some(zero_config()), output_format: format, ..Args::default() };
        args.output_format = format;
        let options = args.options();
        let mut stages = trafilatura::core::Stages {
            content: Box::new(|dom, _, _| (dom.element("body"), String::new())),
            ..trafilatura::core::Stages::default()
        };
        trafilatura::core::extract_with(doc, &options, &[], None, &mut stages).unwrap()
    };
    for (start, marker) in [("3", "3. "), ("\u{b2}", "1. "), ("x", "1. "), ("-2", "1. ")] {
        let doc = format!("<html><body><article><ol start=\"{start}\">{items}</ol></article></body></html>");
        let markdown = run(&doc, Format::Markdown);
        assert!(markdown.starts_with(marker), "{start}: {markdown}");
        let html = run(&doc, Format::Html);
        assert_eq!(html.contains("<ol start=\"3\">"), start == "3", "{start}: {html}");
        assert!(!html.contains(&format!("start=\"{start}\"")) || start == "3", "{start}: {html}");
    }
    // only lists keep a start attribute in XML
    let items = items.replace("<li>", "<li start=\"9\">");
    let cells: String = (0..4)
        .map(|i| format!("<tr><td start=\"9\">Cell number {i} with enough words to count as real text.</td></tr>"))
        .collect();
    for content in [format!("<ol start=\"3\">{items}</ol>"), format!("<table>{cells}</table>")] {
        let xml = run(&format!("<html><body><article>{content}</article></body></html>"), Format::Xml);
        assert_eq!(xml.contains("start=\"3\""), content.starts_with("<ol"), "{xml}");
        assert!(!xml.contains("start=\"9\""), "{xml}");
    }
}

#[test]
fn html_output_preserves_document() {
    for with_metadata in [false, true] {
        let mut dom = Dom::new();
        let body =
            xml_body(&mut dom, "<body><p>Body text.</p><p> </p><list rend=\"ol\"><item>First</item></list></body>");
        let comments = xml_body(&mut dom, "<body><p>A <hi rend=\"#b\">comment</hi>.</p><p> </p></body>");
        let document = Document {
            title: Some("Title".to_owned()),
            body: Some(body),
            commentsbody: Some(comments),
            ..Document::default()
        };
        let before = (dom.to_xml(body), dom.to_xml(comments));
        let result = trafilatura::xmlout::build_html_output(&mut dom, &document, with_metadata);
        let mut output = Dom::new();
        let tree = xml_body(&mut output, &result);
        let select = |expression: &str| trafilatura::xpath::XPath::compiled(expression).strings(&output, tree);
        assert_eq!(select("body/ol/li/text()"), ["First"]);
        assert_eq!(select("body/section[@class='comments']/p/strong/text()"), ["comment"]);
        assert!(trafilatura::xpath::XPath::compiled(".//p[not(normalize-space())]").select(&output, tree).is_empty());
        assert_eq!((dom.to_xml(body), dom.to_xml(comments)), before);
        assert_eq!(trafilatura::xmlout::build_html_output(&mut dom, &document, with_metadata), result);
        assert_eq!(child(&output, tree, "head").is_some(), with_metadata);
    }
}

#[test]
fn html_output_comments_option() {
    let source = "<html><body><article><p>Body text.</p></article><div class=\"comments\"><p>A reader comment.</p></div></body></html>";
    for include_comments in [false, true] {
        let result = zero(source, |args| {
            args.output_format = Format::Html;
            args.include_comments = include_comments;
        })
        .unwrap();
        let mut dom = Dom::new();
        let tree = xml_body(&mut dom, &result);
        let sections = trafilatura::xpath::XPath::compiled("body/section[@class='comments']").select(&dom, tree);
        assert_eq!(!sections.is_empty(), include_comments, "{result}");
        if include_comments {
            assert_eq!(
                trafilatura::xpath::XPath::compiled("body/section/p/text()").strings(&dom, tree),
                ["A reader comment."]
            );
        }
    }
}

#[test]
fn deprecations() {
    // the fork's deprecated no_fallback and as_dict arguments and its max_tree_size argument are
    // Python's API alone: `fast` is the one flag here, and the largest tree size comes from the
    // settings
    let page = "<html><body><article>ABC</article></body></html>";
    assert!(zero(page, |args| args.fast = true).is_some());
    let mut config = zero_config();
    config.set("MAX_TREE_SIZE", "100");
    assert_eq!(Options::with_config(config).max_tree_size, Some(100));
}

#[test]
fn incompatible_options() {
    // the fork warns in its log; the port has no log, the precedence is what remains
    let options = Args { favor_precision: true, favor_recall: true, ..Args::default() }.options();
    assert_eq!(options.focus, trafilatura::settings::Focus::Recall);
}

#[test]
fn tree_cleaning_recall_keeps_paragraphs() {
    let words = "word ".repeat(60);
    let shapes = [
        // a page swallowed by an unclosed aside or button
        ("<html><body><aside><p>only text</p></aside></body></html>".to_owned(), [true, true]),
        (
            "<html><body><button>Menu<div><p>only text</p><p>more text</p></div></button></body></html>".to_owned(),
            [true, true],
        ),
        // fallback copy: its paragraphs do not count as removed content
        ("<html><body><noscript><p>only text</p></noscript></body></html>".to_owned(), [false, false]),
        (
            "<html><body><noscript><p>Enable JS</p></noscript><aside><p>only text</p></aside></body></html>".to_owned(),
            [true, true],
        ),
        // enough text survives outside the paragraphs
        (format!("<html><body><div>{words}</div><aside><p>only text</p></aside></body></html>"), [false, true]),
    ];
    for (doc, expected) in &shapes {
        for (focus, restored) in
            [trafilatura::settings::Focus::Balanced, trafilatura::settings::Focus::Recall].into_iter().zip(expected)
        {
            let options = Options { focus, ..options() };
            let mut dom = Dom::new();
            let tree = html_tree(&mut dom, doc);
            let cleaned = trafilatura::htmlprocessing::tree_cleaning(&mut dom, tree, &options);
            assert_eq!(find(&dom, cleaned, "p").is_some(), *restored, "{doc} {focus:?}");
        }
    }
    let recall = Options { focus: trafilatura::settings::Focus::Recall, ..options() };
    // a later paragraph survives: nothing to undo
    let mut dom = Dom::new();
    let tree = html_tree(&mut dom, "<html><body><aside><p>only text</p></aside><p>kept</p></body></html>");
    let cleaned = trafilatura::htmlprocessing::tree_cleaning(&mut dom, tree, &recall);
    assert!(find(&dom, cleaned, "aside").is_none());
    // a user-added "p" deletes the paragraphs themselves
    let only_p = Options { cleaned_tags: vec!["p".to_owned()], ..recall };
    let tree = html_tree(&mut dom, "<html><body><div><p>only text</p></div></body></html>");
    let cleaned = trafilatura::htmlprocessing::tree_cleaning(&mut dom, tree, &only_p);
    assert!(find(&dom, cleaned, "p").is_some());
}

#[test]
fn tree_cleaning_undo_without_tables() {
    let doc = "<html><body><table><tr><td><p>cell one</p></td><td><p>cell two</p></td></tr></table></body></html>";
    for (focus, kept) in [
        (trafilatura::settings::Focus::Balanced, 0),
        (trafilatura::settings::Focus::Precision, 0),
        (trafilatura::settings::Focus::Recall, 1),
    ] {
        let options = Options { tables: false, focus, ..options() };
        let mut dom = Dom::new();
        let tree = html_tree(&mut dom, doc);
        let cleaned = trafilatura::htmlprocessing::tree_cleaning(&mut dom, tree, &options);
        assert_eq!(dom.iter_tags(cleaned, &["p"]).len(), 2, "{focus:?}");
        assert_eq!(dom.iter_tags(cleaned, &["table"]).len(), kept, "{focus:?}");
    }
}

#[test]
fn tree_cleaning_same_tag_after_nested() {
    let mut dom = Dom::new();
    let tree = html_tree(
        &mut dom,
        "<html><body><div><aside>one<aside>inner</aside></aside>tail1<p>text</p><aside>two</aside>tail2</div></body></html>",
    );
    let cleaned = trafilatura::htmlprocessing::tree_cleaning(&mut dom, tree, &options());
    assert!(find(&dom, cleaned, "aside").is_none());
    assert_eq!(dom.itertext(cleaned).concat(), "tail1texttail2");
}

#[test]
fn extract_undo_drops_script_style() {
    // undoing over-aggressive cleaning recovers prose without restoring <script> or <style> text (#1231)
    let shop = "<!doctype html><html lang=\"de\"><body class=\"cms-page-view page-layout-1column\">\
        <div class=\"page-wrapper\"><header class=\"page-header\"><div class=\"header content\">\
        <span data-action=\"toggle-nav\" class=\"action nav-toggle\"><span>Navigation umschalten</span></span>\
        <div data-block=\"minicart\" class=\"minicart-wrapper\">\
        <script>window.checkout = {\"shoppingCartUrl\":\"https:\\/\\/shop.example\\/checkout\\/cart\\/\",\
        \"baseUrl\":\"https:\\/\\/shop.example\\/\",\"storeId\":\"1\",\"autocomplete\":\"off\",\
        \"captcha\":{\"user_login\":{\"isRequired\":false,\"timestamp\":1796992609}}};</script>\
        <style>.hidden-banner { display: none; }</style>\
        </div></div></header>\
        <footer class=\"page-footer\"><div class=\"footer content\">\
        <p>Erhalten Sie regelmässig Informationen zu unseren Produkten.</p>\
        </div></footer></div></body></html>";
    let aside = "<html><body><aside><p>Main article body paragraph here.</p>\
        <script>var token = 42;</script><style>.x{color:red}</style></aside></body></html>";
    for (page, expected, unexpected) in [
        (shop, &[][..], &["window.checkout", "display: none"][..]),
        (aside, &["Main article body paragraph here."][..], &["var token", "color:red"][..]),
    ] {
        let out = common::extract(page, |args| args.favor_recall = true).unwrap_or_default();
        for text in expected {
            assert!(out.contains(text), "{text}: {out}");
        }
        for text in unexpected {
            assert!(!out.contains(text), "{text}: {out}");
        }
    }
}

#[test]
fn readability_fallback_prunes_cookie_banner() {
    // the readability fallback drops cookie/consent banners (#1228)
    let banner = "To provide the best experiences, we use technologies like cookies to store and/or \
                  access device information. Consenting to these technologies will allow us to process \
                  data such as browsing behavior or unique IDs on this site. Not consenting or \
                  withdrawing consent may adversely affect certain features and functions.";
    let links: String = (0..30)
        .map(|i| format!("<li><a href=\"/s{i}\">Headline {i} about the city council budget vote</a></li>"))
        .collect();
    for class in ["cmplz-cookiebanner", "onetrust-banner-sdk", "cookie-notice"] {
        let doc = format!("<html><body><ul>{links}</ul><div class=\"{class}\"><div>{banner}</div></div></body></html>");
        for recall in [false, true] {
            let out = common::extract(&doc, |args| args.favor_recall = recall).unwrap_or_default();
            assert!(!out.contains("Consenting to these technologies"), "{class} recall={recall}: {out}");
        }
    }
}

#[test]
fn convert_tags_links_off_keeps_contained_links() {
    let doc =
        "<div><a>root</a><span><a>loose</a></span><p><a>para</a></p><table><tr><td><a>cell</a></td></tr></table></div>";
    for (tables, expected) in [(true, vec!["para", "cell"]), (false, vec!["para"])] {
        let options = Options { links: false, tables, ..options() };
        let mut dom = Dom::new();
        let tree = html_tree(&mut dom, doc);
        let converted = trafilatura::htmlprocessing::convert_tags(&mut dom, tree, &options, None);
        let texts: Vec<&str> =
            dom.iter_tags(converted, &["ref"]).into_iter().filter_map(|elem| dom.text(elem)).collect();
        assert_eq!(texts, expected, "tables={tables}");
    }
}

#[test]
fn invalid_charref_does_not_discard_document() {
    let text = "Some article text. ".repeat(30);
    for reference in [
        "&#1;", "&#8;", "&#11;", "&#12;", "&#31;", "&#001;", "&#x1;", "&#X1F;", "&#x0001;", "&#65534;", "&#65535;",
        "&#xFFFE;", "&#xffff;", "&#1",
    ] {
        let page = format!("<html><body><article><p>{text}{reference}</p></article></body></html>");
        for format in [Format::Txt, Format::Xml, Format::Json, Format::Markdown] {
            let result = common::extract(&page, |args| args.output_format = format);
            assert!(
                result.as_deref().is_some_and(|result| result.contains("Some article text.")),
                "{reference} {format:?}"
            );
        }
    }
}

#[test]
fn double_encoded_form_feed_does_not_crash_xmltotxt_or_extract() {
    let mut dom = Dom::new();
    let body = dom.element("body");
    let p = dom.sub_element(body, "p");
    dom.set_text(p, Some("Page 1 &#12; Page 2".to_owned()));
    assert_eq!(trafilatura::xmlout::xml_to_text(&mut dom, Some(body), false), "Page 1  Page 2");
    let text = "Some article text. ".repeat(25);
    let page = format!("<html><body><article><p>{text}&amp;#12; more text.</p></article></body></html>");
    for format in [Format::Txt, Format::Markdown, Format::Json, Format::Csv] {
        let result = common::extract(&page, |args| args.output_format = format).unwrap();
        assert!(result.contains("more text."), "{format:?}: {result}");
    }
}

#[test]
fn invalid_charref_pattern() {
    use trafilatura::parse::repair;
    for codepoint in 0..0x10020u32 {
        let Some(ch) = char::from_u32(codepoint) else { continue };
        // the characters the repair strips
        let expected = repair(&ch.to_string()).is_empty();
        for reference in [
            format!("&#{codepoint};"),
            format!("&#{codepoint:07};"),
            format!("&#x{codepoint:x};"),
            format!("&#x{codepoint:X};"),
            format!("&#x{codepoint:07x};"),
            format!("&#{codepoint}"),
            format!("&#x{codepoint:x}"),
        ] {
            assert_eq!(repair(&reference).is_empty(), expected, "{reference}");
        }
    }
    // valid references and following text are left alone
    assert_eq!(
        repair("&#9;&#10;&#13;&#32;&#039;&#x1F600;&#123;&#x10000;&#xFFFF0;&#1x"),
        "&#9;&#10;&#13;&#32;&#039;&#x1F600;&#123;&#x10000;&#xFFFF0;x"
    );
}

fn tree_page(body: &str) -> String {
    format!("<html><body><article><p>{}</p>{body}</article></body></html>", "Filler text. ".repeat(30))
}

#[test]
fn page_with_comments_and_control_characters() {
    // the fork checks that a parsed tree gives the result of the same page as text; the port's
    // extraction reads text: the page gives the fork's text, without its comments, processing
    // instructions and control characters
    let filler = "Filler text. ".repeat(30);
    let cases = [
        ("<p>Start of the text. End of the text.</p>", "Start of the text. End of the text."),
        ("<p>Start of the text. <!-- note --> End of the text.</p>", "Start of the text. End of the text."),
        ("<p>Start of the text. <?php echo 1; ?> End of the text.</p>", "Start of the text. End of the text."),
        ("<h2>Title <!-- draft --> here</h2><p>Text.</p>", "Title here\nText."),
        ("<ul><li>Item <!-- note --> one</li><li>Item two</li></ul>", "- Item one\n- Item two"),
        ("<blockquote>Quoted <!-- note --> words.</blockquote>", "Quoted  words."),
        ("<p>Some text.\x0b</p>", "Some text."),
        ("<p><b>Some</b> te\x0bxt.</p>", "Some text."),
        ("<p>Some\x0b text.</p><p>More\u{fffe} text.</p>", "Some text.\nMore text."),
        ("<pre><code>a = 1\x0b</code></pre>", "a = 1"),
    ];
    for (body, tail) in cases {
        let page = tree_page(body);
        let expected = format!("{}\n{tail}", filler.trim_end());
        assert_eq!(common::extract(&page, |_| {}).as_deref(), Some(expected.as_str()), "{body}");
        let document = common::bare(&page, |_| {}).unwrap();
        assert_eq!(document.text.as_deref(), Some(expected.as_str()), "{body}");
    }
}

#[test]
fn baseline_page_with_comments_and_control_characters() {
    // html2txt and baseline take the tree of a page with comments and control characters, which
    // stays as it was
    let expected = format!("{}Some text.", "Filler text. ".repeat(30));
    for body in ["<p>Some text.\x0b</p>", "<p>Some <!-- note --> text.</p>", "<p>Some <?php echo 1; ?>text.</p>"] {
        let page = tree_page(body);
        assert_eq!(trafilatura::html2txt(&page, true), expected, "{body}");
        assert_eq!(trafilatura::baseline(&page).2, expected, "{body}");
        let mut dom = Dom::new();
        let tree = trafilatura::parse::fromstring(&mut dom, &page).unwrap();
        let before = dom.to_xml(tree);
        assert_eq!(trafilatura::baseline::html2txt_tree(&mut dom, tree, true), expected, "{body}");
        assert_eq!(trafilatura::baseline::baseline_tree(&mut dom, tree).1, expected, "{body}");
        assert_eq!(dom.to_xml(tree), before, "{body}");
    }
}
