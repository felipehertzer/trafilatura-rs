//! The fork's tests/json_metadata_tests.py: metadata from JSON-LD.
//!
//! The parametrized cases come from the fork's test file (tests/data/params). Python-only
//! mechanics and what stands for them here:
//! - `test_json_metadata_error_fallback` makes JSON-LD processing raise; nothing raises in Rust,
//!   so a block that cannot be read at all must leave the rest of the metadata.
//! - `test_extract_json_processes_list_once` counts calls by monkeypatching; the result is checked.
//! - `JSON_MINIFY.sub(r"\1", ...)` is `minify_json`.
//! - the strict xfail `test_json_webpage_name_across_blocks` is a `should_panic` test.

mod common;

use std::collections::HashSet;

use common::{cases, check_fields, dumps, metadata, metadata_with_url, string};
use serde_json::{Value, json};
use trafilatura::json_metadata::{
    JSON_AUTHOR_1, JSON_AUTHOR_2, extract_json, extract_json_author, extract_json_parse_error, normalize_authors,
    normalize_json, process_parent,
};
use trafilatura::metadata::{extract_meta_json, minify_json};
use trafilatura::parse::fromstring;
use trafilatura::settings::Document;
use trafilatura::tree::Dom;

const FILE: &str = "json_metadata_tests";

fn ld_page(payloads: &[String]) -> String {
    let scripts: String =
        payloads.iter().map(|payload| format!(r#"<script type="application/ld+json">{payload}</script>"#)).collect();
    format!("<html><head>{scripts}</head><body/></html>")
}

/// Serialized with a trailing comma, which sends the block to the regex fallback.
fn broken(schema: &Value) -> String {
    let text = dumps(schema);
    format!("{},}}", &text[..text.len() - 1])
}

fn meta_json(page: &str, metadata: Document) -> Document {
    let mut dom = Dom::new();
    let tree = fromstring(&mut dom, page).unwrap();
    let mut metadata = metadata;
    extract_meta_json(&dom, tree, &mut metadata, None, true);
    metadata
}

fn json_document(schema: &Value) -> Document {
    let mut metadata = Document::default();
    extract_json(schema, &mut metadata, None, true, &HashSet::new());
    metadata
}

fn parent(parents: &[Value], metadata: Document, backup: Option<&str>) -> Document {
    let mut metadata = metadata;
    process_parent(parents, &mut metadata, backup, true, &HashSet::new());
    metadata
}

fn parse_error(text: &str) -> Document {
    let mut metadata = Document::default();
    extract_json_parse_error(text, &mut metadata);
    metadata
}

#[test]
fn test_json_extraction() {
    for (id, params) in cases(FILE, "test_json_extraction") {
        check_fields(&metadata(&string(&params["page"])), &params["expected"], &id);
    }
}

#[test]
fn test_meta_json() {
    for (id, params) in cases(FILE, "test_meta_json") {
        check_fields(&meta_json(params["page"].as_str().unwrap(), Document::default()), &params["expected"], &id);
    }
}

#[test]
fn test_meta_json_replaces_url_sitename() {
    let page = r#"
    <html><body>
    <script type="application/ld+json">
    {
            "@context": "http:\/\/schema.org",
            "@type": "ReportageNewsArticle",
            "url": "https:\/\/www.bbc.com\/news\/entertainment-arts-51582573",
            "publisher": {
                "@type": "NewsMediaOrganization",
                "name": "BBC News",
                "publishingPrinciples": "http:\/\/www.bbc.co.uk\/news\/help-41670342",
                "logo": {
                    "@type": "ImageObject",
                    "url": "https:\/\/www.bbc.co.uk\/news\/special\/2015\/newsspec_10857\/bbc_news_logo.png?cb=1"
                }
            },
        }
    </script>
    </body></html>"#;
    let metadata =
        meta_json(page, Document { sitename: Some("https://bbcnews.com".to_owned()), ..Document::default() });
    check_fields(&metadata, &json!({"sitename": "BBC News", "pagetype": "reportagenewsarticle"}), "bbc");
}

#[test]
fn test_json_minify() {
    let minified = minify_json(r#"{"author": "Curtis Heyen", "keywords": ["fatal stabbing\\", "homicide"]}"#);
    assert!(minified.contains(r#""Curtis Heyen""#));
}

#[test]
fn test_extract_meta_json_control_char() {
    for (id, params) in cases(FILE, "test_extract_meta_json_control_char") {
        let suffix = params["suffix"].as_str().unwrap();
        let payload = concat!(
            r#"{"@context": "https://schema.org", "@graph": ["#,
            r#"{"@type": "Organization", "name": "Acme Corp"}, "#,
            r#"{"@type": "Article", "headline": "Graph based headline", "#,
            "\"description\": \"Body text with a stray control char\x01 inside it.\"}]}"
        );
        let metadata = meta_json(&ld_page(&[format!("{payload}{suffix}")]), Document::default());
        check_fields(
            &metadata,
            &json!({"pagetype": "article", "title": "Graph based headline", "sitename": "Acme Corp"}),
            &id,
        );
    }
}

#[test]
fn test_extract_meta_json_escaped_characters() {
    for (id, params) in cases(FILE, "test_extract_meta_json_escaped_characters") {
        let fields = params["fields"].as_str().unwrap();
        let payload = format!(r#"{{"@context": "https://schema.org", "@type": "NewsArticle", {fields}}}"#);
        check_fields(&meta_json(&ld_page(&[payload]), Document::default()), &params["expected"], &id);
    }
}

#[test]
fn test_extract_meta_json_entities_and_surrogates() {
    for (id, params) in cases(FILE, "test_extract_meta_json_entities_and_surrogates") {
        let section = params["section"].as_str().unwrap();
        let expected = params["expected"].as_str().unwrap();
        let payload =
            format!(r#"{{"@context": "https://schema.org", "@type": "NewsArticle", "articleSection": "{section}"}}"#);
        let metadata = meta_json(&ld_page(&[payload]), Document::default());
        assert_eq!(metadata.categories, [expected], "{id}");
        // the JSON output can be encoded as UTF-8 (a Rust string always can)
        let mut dom = Dom::new();
        let json = trafilatura::xmlout::build_json_output(&mut dom, &metadata, true);
        assert!(json.contains(&format!("\"categories\": \"{expected}\"")), "{id}: {json}");
    }
}

#[test]
fn test_extract_json_multiple_blocks() {
    let schema = json!([
        {"@context": "https://schema.org", "@type": "WebPage", "name": "Flat object"},
        {"@context": "https://schema.org", "@graph": [{"@type": "Article", "headline": "Graph Headline"}]},
    ]);
    assert_eq!(json_document(&schema).title.as_deref(), Some("Graph Headline"));
}

#[test]
fn test_extract_json_null_author() {
    let schema =
        json!({"@context": "https://schema.org", "@type": "Article", "headline": "Some Headline", "author": null});
    let metadata = json_document(&schema);
    assert_eq!(metadata.title.as_deref(), Some("Some Headline"));
    assert_eq!(metadata.author, None);
}

#[test]
fn test_extract_json_parse_error() {
    let blob = concat!(
        r#"{"@type":"Article","author":{"name":"Jane Doe"},"#,
        r#""publisher":{"@type":"Organization","name":"Example Publisher"},"#,
        r#""articleSection":"World News","headline":"Big Story",} BROKEN"#
    );
    let m = parse_error(blob);
    assert_eq!(
        (m.author.as_deref(), m.pagetype.as_deref(), m.sitename.as_deref(), m.categories.clone(), m.title.as_deref()),
        (
            Some("Jane Doe"),
            Some("article"),
            Some("Example Publisher"),
            vec!["World News".to_owned()],
            Some("Big Story")
        )
    );
    assert_eq!(parse_error(r#"{"publisher":{"name":"Acme, Inc"}} X"#).sitename, None);
}

#[test]
fn test_process_parent_keeps_good_sitename() {
    let metadata = Document { sitename: Some("A Long Established Site Name".to_owned()), ..Document::default() };
    let metadata = parent(&[json!({"publisher": {"@type": "Organization", "name": "Pub"}})], metadata, None);
    assert_eq!(metadata.sitename.as_deref(), Some("A Long Established Site Name"));
}

#[test]
fn test_normalize_authors() {
    for (id, params) in cases(FILE, "test_normalize_authors") {
        let current = params["current"].as_str();
        let new = params["new"].as_str().unwrap();
        assert_eq!(normalize_authors(current, new).as_deref(), params["expected"].as_str(), "{id}");
    }
}

#[test]
fn test_normalize_authors_credit_lines() {
    let cases: &[(&str, Option<&str>)] = &[
        (
            "Presented by Reged Ahmad with Richard Luscombe. Produced by Taylah Strano with sound design and mixing from Jacob Round. The executive producer is Hannah Parkes",
            Some("Reged Ahmad; Richard Luscombe; Taylah Strano; Jacob Round; Hannah Parkes"),
        ),
        (
            "Written by Samanth Subramanian and read by Mikhail Sen. Produced by Nicola Alexandrou. The executive producer was Ellie Bury",
            Some("Samanth Subramanian; Mikhail Sen; Nicola Alexandrou; Ellie Bury"),
        ),
        (
            "Presented by Matilda Boseley. Produced by Sanjana Jose. Executive producer Shelley Hepworth",
            Some("Matilda Boseley; Sanjana Jose; Shelley Hepworth"),
        ),
        ("Isabella Lee with additional reporting by Alyx Gorman", Some("Isabella Lee; Alyx Gorman")),
        ("Photographs and text by Giuseppe Nucci", Some("Giuseppe Nucci")),
        ("Steven Band, as told to Deborah Solomon", Some("Deborah Solomon")),
        ("View all posts by Daniel Lemire", Some("Daniel Lemire")),
        ("Tom McIlroy Political editor", Some("Tom McIlroy")),
        ("Graham Readfearn Environment and climate correspondent", Some("Graham Readfearn")),
        ("Sarah Martin Chief political correspondent and Paul Karp", Some("Sarah Martin; Paul Karp")),
        ("Mary Anne Smith editor", Some("Mary Anne Smith")),
        ("By Staff Writer", Some("Staff Writer")),
        ("Tracy Neal, Open Justice multimedia journalist", Some("Tracy Neal")),
        ("Adam Morton in Nadi, Fiji", Some("Adam Morton")),
        (
            "Jason Burke in London and Stephanie Kirchgaessner in Washington",
            Some("Jason Burke; Stephanie Kirchgaessner"),
        ),
        ("Por Noah Trister", Some("Noah Trister")),
        ("Clara Preve e Isabel Debre", Some("Clara Preve; Isabel Debre")),
        ("Isabel Debre y Clara Preve", Some("Isabel Debre; Clara Preve")),
        ("João e Silva", Some("João e Silva")),
        ("Healthy Humor, Inc.", None),
        ("Care Workers Will Be Reclassified", None),
        ("Charlotte Trueman say", Some("Charlotte Trueman")),
        ("Ben Grubb; Bengrubb", Some("Ben Grubb")),
        ("Harrison East", Some("Harrison East")),
    ];
    for (byline, expected) in cases {
        assert_eq!(normalize_authors(None, byline).as_deref(), *expected, "{byline}");
    }
}

#[test]
fn test_normalize_json() {
    for (id, params) in cases(FILE, "test_normalize_json") {
        assert_eq!(normalize_json(params["string"].as_str().unwrap()), params["expected"].as_str().unwrap(), "{id}");
    }
}

#[test]
fn test_extract_json_shapes() {
    let schema =
        json!([{"@context": "https://schema.org", "@graph": [{"@type": "Article", "author": {"name": "Jane Doe"}}]}]);
    assert_eq!(json_document(&schema).author.as_deref(), Some("Jane Doe"));
    let categories =
        parent(&[json!({"@type": "Article", "articleSection": ["News", "Politics"]})], Document::default(), None)
            .categories;
    assert_eq!(categories, ["News", "Politics"]);
    assert_eq!(
        parent(&[json!({"@type": "Person", "name": "Jane Doe"})], Document::default(), None).author.as_deref(),
        Some("Jane Doe")
    );
    let organizations =
        [json!({"@type": "Organization", "name": "AB"}), json!({"@type": "Organization", "name": "ABCD Corp"})];
    assert_eq!(parent(&organizations, Document::default(), None).sitename.as_deref(), Some("ABCD Corp"));
    let ngo = [json!({"@type": "NGO", "name": "International Crisis Group"})];
    assert_eq!(parent(&ngo, Document::default(), None).sitename.as_deref(), Some("International Crisis Group"));
    let corporation = [json!({"@type": "Corporation", "name": "FinCompare GmbH"})];
    assert_eq!(parent(&corporation, Document::default(), None).sitename, None);
    let webpage = json!({"@type": "WebPage", "name": "My Story - Example News"});
    let website = json!({"@type": "WebSite", "name": "Example News"});
    assert_eq!(
        parent(&[webpage.clone(), website], Document::default(), None).sitename.as_deref(),
        Some("Example News")
    );
    assert_eq!(
        parent(std::slice::from_ref(&webpage), Document::default(), None).sitename.as_deref(),
        Some("My Story - Example News")
    );
    assert_eq!(parent(&[webpage], Document::default(), Some("Example")).sitename, None);
}

#[test]
#[should_panic(expected = "Example News")]
fn test_json_webpage_name_across_blocks() {
    // strict xfail in the fork: script blocks are processed one by one, the WebPage name wins in the first
    let webpage = json!({"@context": "https://schema.org", "@type": "WebPage", "name": "My Story - Example News"});
    let organization = json!({"@context": "https://schema.org", "@type": "Organization", "name": "Example News"});
    let sitename = metadata(&ld_page(&[dumps(&webpage), dumps(&organization)])).sitename;
    assert_eq!(sitename.as_deref(), Some("Example News"), "Example News");
}

#[test]
fn test_json_article_subtypes() {
    for (id, params) in cases(FILE, "test_json_article_subtypes") {
        let schema = json!({"@context": "https://schema.org", "@type": params["article_type"], "headline": "Head Line", "author": "Jane Doe"});
        let metadata = metadata(&ld_page(&[dumps(&schema)]));
        assert_eq!(
            (metadata.title.as_deref(), metadata.author.as_deref()),
            (Some("Head Line"), Some("Jane Doe")),
            "{id}"
        );
    }
}

#[test]
fn test_json_wrapped() {
    for (id, params) in cases(FILE, "test_json_wrapped") {
        let (prefix, suffix) = (params["prefix"].as_str().unwrap(), params["suffix"].as_str().unwrap());
        let schema = json!({"@context": "https://schema.org", "@type": "NewsArticle", "headline": "Head Line", "author": "Jane Doe"});
        let found = metadata(&ld_page(&[format!("{prefix}{}{suffix}", dumps(&schema))]));
        assert_eq!((found.title.as_deref(), found.author.as_deref()), (Some("Head Line"), Some("Jane Doe")), "{id}");
        let mut person = schema;
        person["author"] = json!({"@type": "Person", "name": "Jane Doe"});
        let found = metadata(&ld_page(&[format!("{prefix}{}{suffix}", broken(&person))]));
        assert_eq!(
            (found.title.as_deref(), found.author.as_deref()),
            (Some("Head Line"), Some("Jane Doe")),
            "{id} broken"
        );
    }
}

/// `{**a, **b}`: b's keys over a's, a's order first.
fn merged(parts: &[&Value]) -> Value {
    let mut object = serde_json::Map::new();
    for part in parts {
        for (key, value) in part.as_object().expect("an object") {
            object.insert(key.clone(), value.clone());
        }
    }
    Value::Object(object)
}

#[test]
fn test_json_regex_fallback() {
    for (id, params) in cases(FILE, "test_json_regex_fallback") {
        let schema = merged(&[
            &json!({"@context": "https://schema.org"}),
            &params["schema"],
            &json!({"headline": "Real Headline", "author": {"name": "Jane Doe"}}),
        ]);
        let expected = merged(&[&json!({"title": "Real Headline", "author": "Jane Doe"}), &params["expected"]]);
        check_fields(&metadata(&ld_page(&[broken(&schema)])), &expected, &id);
    }
}

#[test]
fn test_json_regex_fallback_keeps_earlier_values() {
    let first = dumps(&json!({"@context": "https://schema.org", "@type": "NewsArticle", "articleSection": "News"}));
    let second = broken(
        &json!({"@context": "https://schema.org", "@type": "NewsArticle", "headline": "JSON Title", "articleSection": []}),
    );
    let found =
        meta_json(&ld_page(&[first, second]), Document { title: Some("Meta Title".to_owned()), ..Document::default() });
    check_fields(&found, &json!({"title": "Meta Title", "categories": ["News"]}), "earlier");
}

#[test]
fn test_json_values() {
    for (id, params) in cases(FILE, "test_json_values") {
        let payloads: Vec<String> = params["payloads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|payload| payload.as_str().map_or_else(|| dumps(payload), str::to_owned))
            .collect();
        check_fields(&metadata(&ld_page(&payloads)), &params["expected"], &id);
    }
}

#[test]
fn test_json_metadata_robustness() {
    assert_eq!(extract_json_author(r#"{"author":{"names":"Jane Doe"}}"#, &JSON_AUTHOR_1).as_deref(), Some("Jane Doe"));
    assert_eq!(extract_json_author(r#"{"author":{"name":"Jane Doe"}}"#, &JSON_AUTHOR_1).as_deref(), Some("Jane Doe"));
    assert_eq!(extract_json_author(r#"{"Person":{"names":"Jane Doe"}}"#, &JSON_AUTHOR_2).as_deref(), Some("Jane Doe"));
    assert_eq!(extract_json_author(r#"{"author":{"name":"Cher"}}"#, &JSON_AUTHOR_1), None);
    assert_eq!(
        extract_json_author(r#"{"author":{"name":"Jane Doe"}},{"author":{"name":"John Roe"}}"#, &JSON_AUTHOR_1)
            .as_deref(),
        Some("Jane Doe; John Roe")
    );
    assert_eq!(parent(&[json!({"publisher": "the name of co"})], Document::default(), None).sitename, None);
    assert_eq!(
        parent(&[json!({"publisher": {"name": "Acme"}})], Document::default(), None).sitename.as_deref(),
        Some("Acme")
    );
    assert_eq!(parent(&[json!({"@type": "Person", "name": ["Jane", "Doe"]})], Document::default(), None).author, None);
    let authors = [json!({"@type": "Article", "author": ["John Doe", "Jane Smith"]})];
    assert_eq!(parent(&authors, Document::default(), None).author.as_deref(), Some("John Doe; Jane Smith"));
    let _ = metadata(&ld_page(&["[123]".to_owned()]));
}

#[test]
fn test_json_metadata_error_fallback() {
    let page = r#"<html><head><title>Test title</title><script type="application/ld+json">{"@context": [}</script></head><body></body></html>"#;
    assert_eq!(metadata(page).title.as_deref(), Some("Test title"));
}

#[test]
fn test_json_author_type_arrays() {
    for (id, params) in cases(FILE, "test_json_author_type_arrays") {
        let author = &params["author"];
        let author = if params["as_array"].as_bool().unwrap() { json!([author]) } else { author.clone() };
        let schema = json!({"@context": "https://schema.org", "@type": "NewsArticle", "author": author});
        assert_eq!(metadata(&ld_page(&[dumps(&schema)])).author.as_deref(), params["expected"].as_str(), "{id}");
    }
}

#[test]
fn test_json_article_type_arrays() {
    for (id, params) in cases(FILE, "test_json_article_type_arrays") {
        let schema = json!({
            "@context": "https://schema.org",
            "@type": params["article_type"],
            "author": {"@type": params["author_type"], "name": "Jane Doe"},
            "publisher": {"@type": "Organization", "name": "Example News"},
            "headline": "Example headline",
            "articleSection": "News",
        });
        let found = metadata(&ld_page(&[dumps(&schema)]));
        assert_eq!(found.author.as_deref(), Some("Jane Doe"), "{id}");
        assert_eq!(found.pagetype.as_deref(), params["pagetype"].as_str(), "{id}");
        assert_eq!(found.sitename.as_deref(), Some("Example News"), "{id}");
        assert_eq!(found.title.as_deref(), Some("Example headline"), "{id}");
        assert_eq!(found.categories, ["News"], "{id}");
    }
}

#[test]
fn test_json_node_type_arrays() {
    for (id, params) in cases(FILE, "test_json_node_type_arrays") {
        let schema = json!({
            "@context": "https://schema.org",
            "@type": params["node_type"],
            "name": "Example Name",
            "author": {"@type": "Person", "name": "Nested Author"},
        });
        let found = metadata(&ld_page(&[dumps(&schema)]));
        assert_eq!(
            (found.author.as_deref(), found.pagetype.as_deref(), found.sitename.as_deref()),
            (params["author"].as_str(), params["pagetype"].as_str(), params["sitename"].as_str()),
            "{id}"
        );
    }
}

#[test]
fn test_extract_json_processes_list_once() {
    let schema = json!([
        {"@context": "https://schema.org", "@type": "NewsArticle", "headline": "A"},
        {"@context": "https://schema.org", "@type": "NewsArticle", "headline": "B"},
    ]);
    assert_eq!(json_document(&schema).title.as_deref(), Some("A"));
}

#[test]
fn test_json_context() {
    for (id, params) in cases(FILE, "test_json_context") {
        let context = params["context"].as_str().unwrap();
        let payload = format!(
            r#"{{"@context": {context}, "@type": "NewsArticle", "author": {{"@type": "Person", "name": "Jane Doe"}}}}"#
        );
        assert_eq!(metadata(&ld_page(&[payload])).author.as_deref(), params["author"].as_str(), "{id}");
    }
}

#[test]
fn test_json_malformed_items() {
    for (id, params) in cases(FILE, "test_json_malformed_items") {
        let found = metadata(&ld_page(&[params["payload"].as_str().unwrap().to_owned()]));
        assert_eq!(
            (found.title.as_deref(), found.author.as_deref()),
            (Some("Real Headline"), params["author"].as_str()),
            "{id}"
        );
    }
}

#[test]
fn test_json_non_string_values_metadata() {
    let payload = r#"{"@context":"https://schema.org","@type":"NewsArticle","headline":["a","b"],"articleSection":[{"x":1},"News"]}"#;
    let page = format!(
        r#"<html><head><script type="application/ld+json">{payload}</script><meta name="keywords" content="a&#1;,b"></head><body><article><p>{}</p></article></body></html>"#,
        "Some article text here. ".repeat(20)
    );
    let found = metadata(&page);
    assert_eq!(found.title.as_deref(), Some("a"));
    assert_eq!(found.categories, ["News"]);
    assert_eq!(found.tags, ["a", "b"]);
}

#[test]
fn test_json_non_string_values() {
    let payload = r#"{"@context":"https://schema.org","@type":"NewsArticle","headline":["a","b"],"articleSection":[{"x":1},"News"]}"#;
    let page = format!(
        r#"<html><head><script type="application/ld+json">{payload}</script><meta name="keywords" content="a&#1;,b"></head><body><article><p>{}</p></article></body></html>"#,
        "Some article text here. ".repeat(20)
    );
    for format in [
        trafilatura::Format::Txt,
        trafilatura::Format::Xml,
        trafilatura::Format::XmlTei,
        trafilatura::Format::Html,
        trafilatura::Format::Json,
    ] {
        let result = common::extract(&page, |args| {
            args.output_format = format;
            args.with_metadata = true;
        });
        assert!(result.is_some_and(|result| !result.is_empty()), "{format:?}");
    }
    let found = metadata(&page);
    assert_eq!(found.title.as_deref(), Some("a"));
    assert_eq!(found.categories, ["News"]);
    assert_eq!(found.tags, ["a", "b"]);
}

#[test]
fn test_json_article_section_values() {
    for (id, params) in cases(FILE, "test_json_article_section_values") {
        let schema = json!({"@context": "https://schema.org", "@type": "NewsArticle", "headline": "Storm hits coast", "articleSection": params["section"]});
        let found = metadata(&format!(
            r#"<html><head><script type="application/ld+json">{}</script></head></html>"#,
            dumps(&schema)
        ));
        let expected: Vec<String> =
            params["categories"].as_array().unwrap().iter().map(|value| value.as_str().unwrap().to_owned()).collect();
        assert_eq!((found.title.as_deref(), found.categories), (Some("Storm hits coast"), expected), "{id}");
    }
}

#[test]
fn test_json_article_image() {
    const JSON_IMAGE: &str = "https://example.org/story.jpg";
    for (id, params) in cases(FILE, "test_json_article_image") {
        let graph = json!([
            null,
            {"@type": "Organization", "name": "Example News", "logo": {"url": "https://example.org/logo.jpg"}},
            {"@type": "NewsArticle", "mainEntityOfPage": {"@id": "https://example.org/story"}, "image": params["image"]},
            {"@type": "ImageObject", "@id": "#photo", "url": JSON_IMAGE},
        ]);
        let schema = dumps(&json!({"@context": "https://schema.org", "@graph": graph}));
        let page = format!(r#"<html><head><script type="application/ld+json">{schema}</script></head><body/></html>"#);
        assert_eq!(metadata_with_url(&page, "https://example.org/story").image.as_deref(), Some(JSON_IMAGE), "{id}");
        let page = page.replace("<head>", r#"<head><meta property="og:image" content="https://example.org/og.jpg"/>"#);
        assert_eq!(
            metadata_with_url(&page, "https://example.org/story").image.as_deref(),
            Some("https://example.org/og.jpg"),
            "{id}"
        );
    }
}

#[test]
fn test_normalize_authors_datelines() {
    for (id, params) in cases(FILE, "test_normalize_authors_datelines") {
        assert_eq!(normalize_authors(None, &string(&params["byline"])).as_deref(), params["expected"].as_str(), "{id}");
    }
}

#[test]
fn test_normalize_authors_credit_prefixes() {
    for (id, params) in cases(FILE, "test_normalize_authors_credit_prefixes") {
        assert_eq!(normalize_authors(None, &string(&params["byline"])).as_deref(), params["expected"].as_str(), "{id}");
    }
}
