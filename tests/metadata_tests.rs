//! The fork's tests/metadata_tests.py: titles, authors, URLs, dates, site names, categories,
//! tags, licenses, images and the declared language.
//!
//! The parametrized cases come from the fork's test file (tests/data/params). Python-only
//! mechanics and what stands for them here:
//! - `Document.from_dict` + `clean_and_trim` on values of any type is `document_from_values`,
//!   which takes them as JSON gives them.
//! - `document.as_dict()` is the document's fields.
//! - `extract_metadata(..., date_config={...})` with some keys is `DateParams` with the others
//!   at their defaults; "the dictionary is not mutated" has no Rust counterpart (it is borrowed).
//! - `extract_metainfo(tree, [XPath(...)])` takes what the expressions select.
//! - `Extractor(...)` is `Args::options()`.

mod common;

use std::collections::HashSet;

use common::{cases, field, metadata, metadata_with_url, metadata_without, string};
use serde_json::{Value, json};
use trafilatura::metadata::{
    METANAME_AUTHOR, METANAME_DESCRIPTION, METANAME_IMAGE, METANAME_PUBLISHER, METANAME_TAG, METANAME_TITLE,
    check_authors, document_from_values, extract_metainfo, extract_title, extract_url, normalize_tags,
};
use trafilatura::parse::fromstring;
use trafilatura::settings::{DateParams, Document, Format};
use trafilatura::tree::Dom;
use trafilatura::xpath::XPath;
use trafilatura::{Args, MetadataOptions, extract_metadata};

const FILE: &str = "metadata_tests";

fn head_page(head: &str) -> String {
    format!("<html><head>{head}</head><body/></html>")
}

fn text(value: &Value) -> Option<String> {
    (!value.is_null()).then(|| string(value))
}

fn metadata_dated(html: &str, date_params: DateParams) -> Document {
    extract_metadata(html, &MetadataOptions { date_params, ..MetadataOptions::default() })
}

fn optional_url(html: &str, url: Option<String>) -> Document {
    match url {
        Some(url) => metadata_with_url(html, &url),
        None => metadata(html),
    }
}

#[test]
fn test_tags_with_complete_opengraph_metadata() {
    let document = r#"<html><head>
        <meta property="og:title" content="Example article"/>
        <meta property="og:author" content="Jane Smith"/>
        <meta property="og:url" content="https://example.org/post"/>
        <meta property="og:description" content="Example description"/>
        <meta property="og:site_name" content="Example News"/>
        <meta property="og:image" content="https://example.org/image.jpg"/>
        <meta name="keywords" content="science, research"/>
        <meta property="article:tag" content="astronomy"/>
        <meta name="twitter:title" content="Alternative title"/>
        </head><body><article>Example article content.</article></body></html>"#;
    let found = metadata(document);
    assert_eq!(found.tags, ["science", "research", "astronomy"]);
    assert_eq!(found.title.as_deref(), Some("Example article"));
    assert_eq!(found.author.as_deref(), Some("Jane Smith"));
    assert_eq!(found.image.as_deref(), Some("https://example.org/image.jpg"));
}

/// The cases that compare one field of `extract_metadata(doc)` with `expected`.
fn field_cases(test: &str, name: &str) {
    for (id, params) in cases(FILE, test) {
        let document = metadata(&string(&params["doc"]));
        assert_eq!(field(&document, name), params["expected"], "{id}");
    }
}

#[test]
fn test_titles() {
    field_cases("test_titles", "title");
}

#[test]
fn test_author_blacklist() {
    let found = metadata_without(
        r#"<html><head><meta itemprop="author" content="Jenny Smith"/></head><body></body></html>"#,
        &["Jenny Smith"],
    );
    assert_eq!(found.author, None);
    // a JSON-LD author is filtered (first check, before the markup fallback)
    let found = metadata_without(
        r#"<html><body><script type="application/ld+json">{"@context":"https://schema.org","@type":"Article","author":{"name":"Jane Doe"}}</script></body></html>"#,
        &["Jane Doe"],
    );
    assert_eq!(found.author, None);
    // a blacklisted JSON-LD author leaves room for the markup author
    let found = metadata_without(
        r#"<html><body><script type="application/ld+json">{"@context":"https://schema.org","@type":"Article","author":{"name":"Jane Doe"}}</script><a class="author">John Roe</a></body></html>"#,
        &["Jane Doe"],
    );
    assert_eq!(found.author.as_deref(), Some("John Roe"));
    // a markup-extracted author is filtered on the recheck pass
    let found = metadata_without(r#"<html><body><a class="author">Jane Doe</a></body></html>"#, &["Jane Doe"]);
    assert_eq!(found.author, None);
    // a single-word meta author is discarded
    assert_eq!(metadata(r#"<html><head><meta name="author" content="Cher"/></head><body/></html>"#).author, None);
    let blacklist: HashSet<String> = ["A", "b"].into_iter().map(str::to_owned).collect();
    assert_eq!(check_authors("a; B; c; d", &blacklist).as_deref(), Some("c; d"));
    assert_eq!(check_authors("a;B;c;d", &blacklist).as_deref(), Some("c; d"));
    // regression: author_blacklist alone must enable with_metadata
    let args = Args { author_blacklist: ["X".to_owned()].into_iter().collect(), ..Args::default() };
    assert!(args.options().with_metadata);
    assert!(!Args::default().options().with_metadata);
}

#[test]
fn test_author_from_meta() {
    field_cases("test_author_from_meta", "author");
}

#[test]
fn test_author_from_markup() {
    field_cases("test_author_from_markup", "author");
}

#[test]
fn test_url() {
    for (id, params) in cases(FILE, "test_url") {
        let found = optional_url(&head_page(&string(&params["head"])), text(&params["default_url"]));
        assert_eq!(found.url.as_deref(), Some("https://example.org"), "{id}");
    }
}

#[test]
fn test_extract_url() {
    for (id, params) in cases(FILE, "test_extract_url") {
        let mut dom = Dom::new();
        let tree = fromstring(&mut dom, &head_page(&string(&params["head"]))).unwrap();
        assert_eq!(extract_url(&dom, tree, None), text(&params["expected"]), "{id}");
    }
}

#[test]
fn test_clean_and_trim() {
    for (id, params) in cases(FILE, "test_clean_and_trim") {
        let document = document_from_values(params["fields"].as_object().unwrap());
        for (name, expected) in params["expected"].as_object().unwrap() {
            assert_eq!(&field(&document, name), expected, "{id}: {name}");
        }
    }
}

#[test]
fn test_description() {
    let found =
        metadata(r#"<html><head><meta itemprop="description" content="Description"/></head><body></body></html>"#);
    assert_eq!(found.description.as_deref(), Some("Description"));
    let found = metadata(
        r#"<html><head><meta property="og:description" content="&amp;#13; A Northern Territory action plan, which includes plans to support development and employment on Aboriginal land, has received an update. &amp;#13..." /></head><body></body></html>"#,
    );
    assert_eq!(
        found.description.as_deref(),
        Some(
            "A Northern Territory action plan, which includes plans to support development and employment on Aboriginal land, has received an update. ..."
        )
    );
    // escaped markup is removed as in the other meta tags
    let found = metadata(&head_page(
        r#"<meta property="og:description" content="&lt;p&gt;I did &lt;a href=&quot;/x&quot;&gt;this&lt;/a&gt;&lt;/p&gt;"/>"#,
    ));
    assert_eq!(found.description.as_deref(), Some("I did this"));
}

#[test]
fn test_dates() {
    for (id, params) in cases(FILE, "test_dates") {
        let extensive = params["extensive"].as_bool().unwrap();
        let found = metadata_dated(&string(&params["doc"]), DateParams::new(extensive));
        assert_eq!(found.date, text(&params["expected"]), "{id}");
    }
}

#[test]
fn test_sitename() {
    for (id, params) in cases(FILE, "test_sitename") {
        assert_eq!(metadata(&head_page(&string(&params["head"]))).sitename, text(&params["expected"]), "{id}");
    }
}

#[test]
fn test_meta() {
    let mut dom = Dom::new();
    let doc =
        fromstring(&mut dom, "<html><p class='test'>a</p><p class='other'>b</p><p type='this'>cde</p></html>").unwrap();
    let select = |dom: &Dom, source: &str| XPath::compiled(source).select(dom, doc);
    assert_eq!(extract_metainfo(&dom, [select(&dom, ".//p[@class]")].into_iter(), 200), None);
    assert_eq!(extract_metainfo(&dom, [select(&dom, ".//p[@type]")].into_iter(), 200).as_deref(), Some("cde"));

    let found = metadata(
        r#"<html><head><meta property="og:title" content="Open Graph Title"/><meta property="og:author" content="Jenny Smith"/><meta property="og:description" content="This is an Open Graph description"/><meta property="og:site_name" content="My first site"/><meta property="og:url" content="https://example.org/test"/><meta property="og:type" content="Open Graph Type"/></head><body><a rel="license" href="https://creativecommons.org/">Creative Commons</a></body></html>"#,
    );
    assert_eq!(found.pagetype.as_deref(), Some("open graph type"));
    assert_eq!(found.title.as_deref(), Some("Open Graph Title"));
    assert_eq!(found.author.as_deref(), Some("Jenny Smith"));
    assert_eq!(found.description.as_deref(), Some("This is an Open Graph description"));
    assert_eq!(found.sitename.as_deref(), Some("My first site"));
    assert_eq!(found.url.as_deref(), Some("https://example.org/test"));
    assert_eq!(found.license.as_deref(), Some("Creative Commons"));

    // all OpenGraph fields present
    let found = metadata(
        r#"<html><head><meta property="og:title" content="T"/><meta property="og:author" content="A B"/><meta property="og:url" content="https://e.org"/><meta property="og:description" content="D"/><meta property="og:site_name" content="S"/><meta property="og:image" content="https://e.org/i.jpg"/></head><body/></html>"#,
    );
    assert_eq!(found.title.as_deref(), Some("T"));
    assert_eq!(found.image.as_deref(), Some("https://e.org/i.jpg"));

    let found = metadata(
        r#"<html><head><meta name="dc.title" content="Open Graph Title"/><meta name="dc.creator" content="Jenny Smith"/><meta name="dc.description" content="This is an Open Graph description"/></head><body></body></html>"#,
    );
    assert_eq!(found.title.as_deref(), Some("Open Graph Title"));
    assert_eq!(found.author.as_deref(), Some("Jenny Smith"));
    assert_eq!(found.description.as_deref(), Some("This is an Open Graph description"));

    let found = metadata(r#"<html><head><meta itemprop="headline" content="Title"/></head><body></body></html>"#);
    assert_eq!(found.title.as_deref(), Some("Title"));

    // catch errors
    let found = metadata("");
    for name in [
        "title",
        "author",
        "url",
        "hostname",
        "description",
        "sitename",
        "date",
        "fingerprint",
        "id",
        "license",
        "language",
        "image",
        "pagetype",
        "text",
        "comments",
        "raw_text",
    ] {
        assert_eq!(field(&found, name), Value::Null, "{name}");
    }
    assert!(found.categories.is_empty() && found.tags.is_empty() && found.filedate.is_none());
    assert_eq!(metadata("<html><title></title></html>").sitename, None);
    let title = metadata(&format!("<html><head><title>{}</title></head></html>", "AAA".repeat(10000))).title.unwrap();
    assert!(title.ends_with('…'));
    assert_eq!(title.chars().count(), 10000);
    assert_eq!(metadata(r#"<html><head><meta otherkey="example" content="Unknown text"/></head></html>"#).title, None);
    assert_eq!(metadata("<html><head><title></title><title></title><title></title></head></html>").title, None);
    assert_eq!(metadata(r#"<html><body><script type="application/ld+json"></script></body></html>"#).title, None);
}

#[test]
fn test_normalize_tags() {
    assert_eq!(normalize_tags("   "), "");
    assert_eq!(normalize_tags(" 1 &amp; 2 "), "1 & 2");
}

#[test]
fn test_catstags() {
    for (id, params) in cases(FILE, "test_catstags") {
        let document = metadata(&string(&params["doc"]));
        assert_eq!(field(&document, params["attr"].as_str().unwrap()), params["expected"], "{id}");
    }
}

#[test]
fn test_catstags_nested_blocks() {
    for (id, params) in cases(FILE, "test_catstags_nested_blocks") {
        let block = string(&params["block"]);
        let (attr, href) = (string(&params["attr"]), string(&params["href"]));
        let tag = block.split_whitespace().next().unwrap();
        let rows: String = (0..1000)
            .map(|i| {
                format!(
                    "<{block}><{block}><a href='{href}t{i}/'>T{i}</a></{tag}><a href='{href}u{i}/'>U{i}</a></{tag}>"
                )
            })
            .collect();
        let expected: Vec<String> = (0..1000).flat_map(|i| [format!("T{i}"), format!("U{i}")]).collect();
        let document = metadata(&format!("<html><body><{block}>{rows}</{tag}></body></html>"));
        assert_eq!(field(&document, &attr), json!(expected), "{id}");
    }
}

#[test]
fn test_tags_and_categories_sources() {
    for (id, params) in cases(FILE, "test_tags_and_categories_sources") {
        let page =
            format!("<html><head>{}</head><body>{}</body></html>", string(&params["head"]), string(&params["body"]));
        let document = metadata(&page);
        assert_eq!(json!(document.tags), params["tags"], "{id}");
        assert_eq!(json!(document.categories), params["categories"], "{id}");
    }
}

#[test]
fn test_date_config() {
    let config = DateParams { original_date: true, ..DateParams::new(false) };
    let doc = "<html><head><title>T</title></head><body><p>x</p></body></html>";
    assert_eq!(metadata_dated(doc, config).title.as_deref(), Some("T"));
    // partial parameters keep the defaults
    let page = head_page(
        r#"<meta property="article:published_time" content="2020-01-01"/><meta property="article:modified_time" content="2023-05-05"/>"#,
    );
    let later = DateParams { max_date: Some("2030-01-01".to_owned()), ..DateParams::new(true) };
    let found = metadata_dated(&page, later.clone());
    assert_eq!((found.date.as_deref(), found.filedate.as_deref()), (Some("2020-01-01"), Some("2030-01-01")));
    let args = Args { date_extraction_params: Some(later), ..Args::default() };
    assert!(args.options().date_params.original_date);
}

#[test]
fn test_extract_title_fallbacks() {
    let title = |page: &str| {
        let mut dom = Dom::new();
        let tree = fromstring(&mut dom, page).unwrap();
        extract_title(&mut dom, tree)
    };
    assert_eq!(title("<html><body><h1>  A  </h1><h1>B</h1></body></html>").as_deref(), Some("A"));
    assert_eq!(title("<html><body><p>x</p></body></html>"), None);
    // regression #400: an empty single <h1> must not block a non-empty <h2>
    assert_eq!(title("<html><body><h1></h1><h2>Real Title</h2></body></html>").as_deref(), Some("Real Title"));
}

#[test]
fn test_license() {
    field_cases("test_license", "license");
}

#[test]
fn test_images() {
    field_cases("test_images", "image");
}

#[test]
fn test_document_as_dict() {
    let htmldoc = r#"
    <html>
    <head>
        <title>Test Title</title>
        <meta itemprop="author" content="Jenny Smith" />
        <meta property="og:url" content="https://example.org" />
        <meta itemprop="description" content="Description" />
        <meta property="og:published_time" content="2017-09-01" />
        <meta name="article:publisher" content="The Newspaper" />
        <meta property="image" content="https://example.org/example.jpg" />
    </head>
    <body>
        <p class="entry-categories">
        <a href="https://example.org/category/cat1/">Cat1</a>,
        <a href="https://example.org/category/cat2/">Cat2</a>
        </p>
        <p>
        <a href="https://creativecommons.org/licenses/by-sa/4.0/" rel="license"
            >CC BY-SA</a
        >
        </p>
    </body>
    </html>
    "#;
    let document = metadata(htmldoc);
    for (name, expected) in [
        ("title", json!("Test Title")),
        ("author", json!("Jenny Smith")),
        ("url", json!("https://example.org")),
        ("description", json!("Description")),
        ("sitename", json!("The Newspaper")),
        ("date", json!("2017-09-01")),
        ("categories", json!(["Cat1", "Cat2"])),
        ("license", json!("CC BY-SA 4.0")),
        ("image", json!("https://example.org/example.jpg")),
    ] {
        assert_eq!(field(&document, name), expected, "{name}");
    }
}

#[test]
fn test_block_boundaries_not_fused() {
    let title = metadata("<html><body><h1><div>Kicker</div><div>Main headline</div></h1></body></html>");
    assert_eq!(title.title.as_deref(), Some("Kicker Main headline"));
    let cats = metadata(
        r#"<html><body><h1>T</h1><p class="entry-categories"><a href="/category/local"><div>Local</div><div>News</div></a></p></body></html>"#,
    );
    assert_eq!(cats.categories, ["Local News"]);
    let lic = metadata(
        r#"<html><body><h1>T</h1><footer><a rel="license" href="/legal"><div>Content</div><div>under our terms</div></a></footer></body></html>"#,
    );
    assert_eq!(lic.license.as_deref(), Some("Content under our terms"));
    let inline = metadata("<html><body><h1>Hyper<span>link</span>ed</h1></body></html>");
    assert_eq!(inline.title.as_deref(), Some("Hyperlinked"));
}

#[test]
fn test_tei_publisher_from_hostname() {
    let tei = |page: &str, url: &str| {
        common::extract(page, |args| {
            args.url = Some(url.to_owned());
            args.output_format = Format::XmlTei;
            args.with_metadata = true;
        })
        .unwrap()
    };
    let page = format!("<html><body><article><p>{}</p></article></body></html>", "Some article text here. ".repeat(30));
    assert!(tei(&page, "https://example.org/page").contains("<publisher>example.org</publisher>"));
    let page = format!(r#"<html><head><meta property="og:site_name" content="Example.org"/></head>{}"#, &page[6..]);
    assert!(tei(&page, "https://www.example.org/page").contains("<publisher>example.org</publisher>"));
}

#[test]
fn test_title_site_suffix() {
    for (id, params) in cases(FILE, "test_title_site_suffix") {
        let sitename = text(&params["sitename"]);
        let site =
            sitename.map(|name| format!(r#"<meta property="og:site_name" content="{name}"/>"#)).unwrap_or_default();
        let page = head_page(&format!(r#"<meta property="og:title" content="{}"/>{site}"#, string(&params["title"])));
        assert_eq!(optional_url(&page, text(&params["url"])).title, text(&params["expected"]), "{id}");
    }
}

#[test]
fn test_title_from_headline() {
    for (id, params) in cases(FILE, "test_title_from_headline") {
        let page = format!(
            r#"<html><head><meta property="og:title" content="{}"/></head><body>{}</body></html>"#,
            string(&params["title"]),
            string(&params["body"])
        );
        assert_eq!(metadata_with_url(&page, "https://www.example.org/a").title, text(&params["expected"]), "{id}");
    }
}

#[test]
fn test_title_from_headline_skips_the_site_name() {
    let head = r#"<meta property="og:title" content="Example Gazette | Rain expected across the region"/><meta property="og:site_name" content="Example Gazette"/>"#;
    let page = format!("<html><head>{head}</head><body><h1>Example Gazette</h1></body></html>");
    let title = metadata_with_url(&page, "https://www.example.org/a").title;
    assert_eq!(title.as_deref(), Some("Example Gazette | Rain expected across the region"));
}

#[test]
fn test_title_adjacent_separators() {
    let found = metadata(&head_page("<title>C++ - | Site.com</title>"));
    assert_eq!((found.title.as_deref(), found.sitename.as_deref()), (Some("C++"), Some("Site.com")));
}

#[test]
fn test_meta_name_sets_disjoint() {
    let sets =
        [METANAME_AUTHOR, METANAME_DESCRIPTION, METANAME_IMAGE, METANAME_PUBLISHER, METANAME_TAG, METANAME_TITLE];
    let total: usize = sets.iter().map(|set| set.len()).sum();
    let union: HashSet<&str> = sets.iter().flat_map(|set| set.iter().copied()).collect();
    assert_eq!(total, union.len());
}

#[test]
fn test_relative_meta_image() {
    for (id, params) in cases(FILE, "test_relative_meta_image") {
        let page = head_page(&format!(r#"<meta property="og:image" content="{}"/>"#, string(&params["image"])));
        assert_eq!(optional_url(&page, text(&params["url"])).image, text(&params["expected"]), "{id}");
    }
}

fn wrap(marker: &str, inner: &str) -> String {
    let tag = marker[1..marker.len() - 1].split_whitespace().next().unwrap();
    format!("<html><body>{marker}{inner}</{tag}></body></html>")
}

#[test]
fn test_author_markers() {
    for (id, params) in cases(FILE, "test_author_markers") {
        let page = wrap(&string(&params["marker"]), "Jenny Smith")
            .replace("<body>", &format!("<body>{}", string(&params["decoy"])));
        assert_eq!(metadata(&page).author.as_deref(), Some("Jenny Smith"), "{id}");
    }
}

#[test]
fn test_author_discard_markers() {
    for (id, params) in cases(FILE, "test_author_discard_markers") {
        let page = wrap(&string(&params["marker"]), r#"<span class="author">Jenny Smith</span>"#);
        assert_eq!(metadata(&page).author, None, "{id}");
    }
}

#[test]
fn test_markup_language() {
    for (id, params) in cases(FILE, "test_markup_language") {
        assert_eq!(metadata(&string(&params["page"])).language, text(&params["expected"]), "{id}");
    }
}

#[test]
fn test_byline_timestamps() {
    for (id, params) in cases(FILE, "test_byline_timestamps") {
        let page = format!("<html><body>{}</body></html>", string(&params["byline"]));
        assert_eq!(metadata(&page).author, text(&params["expected"]), "{id}");
    }
}

#[test]
fn test_byline_not_read_from_post_container() {
    for (id, params) in cases(FILE, "test_byline_not_read_from_post_container") {
        let page = format!("<html><body>{}</body></html>", string(&params["post"]));
        assert_eq!(metadata(&page).author, text(&params["expected"]), "{id}");
    }
}
