//! The fork's tests/feeds_tests.py: feed links, feed discovery and the feed search.
//!
//! The network is the fork's canned one (`common::network`); a test that patches `fetch_url`
//! gives the transport the same answers. Python-only mechanics and what stands for them here:
//! - `patch("trafilatura.feeds.sleep")` and the calls it records: the waits the network logs.
//! - `patch("trafilatura.feeds.find_feed_urls", _capture)` in `test_try_homepage_forwards_args`: the
//!   home page's search is checked to get `external` (its external links are kept) and the wait
//!   before it to get `sleep_time`.
//! - `extract_links(None, ...)`: an empty text.

#![cfg(feature = "download")]

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use common::network::{Answer, Network};
use trafilatura::config::Config;
use trafilatura::courlan::get_hostinfo;
use trafilatura::downloads::Response;
use trafilatura::feeds::{
    FeedParameters, determine_feed, extract_links, find_feed_urls, find_links, handle_link_list, has_rss_root,
    is_potential_feed, probe_gnews,
};

const XMLDECL: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n";

fn resource(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/data/resources/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn params(base: &str, domain: &str, reference: &str) -> FeedParameters {
    FeedParameters::new(base, domain, reference, false, None)
}

fn search(url: &str, sleep_time: Option<f64>) -> Vec<String> {
    find_feed_urls(url, None, false, sleep_time, &Config::default())
}

#[test]
fn test_rdf_feed_admission() {
    let network = Network::canned();
    let feed_url = "https://example.org/feed.rdf";
    let article_url = "https://example.org/article1";
    for prefix in [
        "",
        "\u{feff}",
        "<!-- generator -->",
        &format!("<!--{}-->", "generator ".repeat(20)),
        "<!DOCTYPE rdf:RDF>",
        XMLDECL,
    ] {
        let feed = format!(
            "{prefix}<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns=\"http://purl.org/rss/1.0/\"><channel rdf:about=\"https://example.org/feed.rdf\"><title>Example</title><link>https://example.org/</link><description>Example feed</description><items><rdf:Seq><rdf:li rdf:resource=\"https://example.org/article1\"/></rdf:Seq></items></channel><item rdf:about=\"https://example.org/article1\"><title>Article</title><link>{article_url}</link></item></rdf:RDF>"
        );
        let found = extract_links(&feed, &params("https://example.org", "example.org", feed_url));
        assert_eq!(found, [article_url], "{prefix:?}");
        network.answer_all(Some(&feed));
        assert_eq!(search(feed_url, Some(0.0)), [article_url], "{prefix:?}");
    }
}

#[test]
fn test_feed_admission_rejects_non_feed_roots() {
    for source in [
        "<html></html>",
        "<RDFnotfeed><link>https://example.org/article1</link></RDFnotfeed>",
        "<!-- unclosed <rdf:RDF>",
    ] {
        assert!(!is_potential_feed(source), "{source}");
    }
}

#[test]
fn test_atom_extraction() {
    let base = params("https://example.org", "example.org", "");
    assert!(extract_links("", &base).is_empty());
    assert!(extract_links("<html></html>", &base).is_empty());
    assert!(!extract_links(&resource("feed1.atom"), &base).is_empty());
    let dwds = params("https://www.dwds.de", "dwds.de", "");
    let feed = format!(
        r#"{XMLDECL}<link type="application/atom+xml" rel="self" href="https://www.dwds.de/api/feed/themenglossar/Corona"/>"#
    );
    assert!(extract_links(&feed, &dwds).is_empty());
    let own = params("http://example.org", "example.org", "http://example.org");
    assert!(
        extract_links(&format!(r#"{XMLDECL}<link rel="self" href="http://example.org/article1/"/>"#), &own).is_empty()
    );
    let feed = format!(r#"{XMLDECL}<link type="application/atom+xml" rel="self" href="123://api.exe"/>"#);
    assert!(extract_links(&feed, &base).is_empty());
    let slash = params("http://example.org/", "example.org", "http://example.org");
    assert_eq!(
        extract_links(&format!(r#"{XMLDECL}<link href="http://example.org/article1/"rest"/>"#), &slash),
        ["http://example.org/article1/"]
    );
}

#[test]
fn test_atom_link_attributes() {
    let base = params("https://example.org", "example.org", "");
    for (id, case) in common::cases("feeds_tests", "test_atom_link_attributes") {
        let link = common::string(&case["link"]);
        let expected: Vec<String> = serde_json::from_value(case["expected"].clone()).unwrap();
        assert_eq!(extract_links(&format!("<feed>{link}</feed>"), &base), expected, "{id}");
    }
}

#[test]
fn test_atom_related_link() {
    let base = params("https://example.org", "example.org", "");
    let feed = "<feed><entry><link rel=\"alternate\" type=\"text/html\" href=\"https://news.example.net/story\"/>\n<link rel=\"shorturl\" type=\"text/html\" href=\"https://example.com/s/ab1\"/>\n<link rel=\"related\" type=\"text/html\" href=\"https://example.org/linked/2026/10/29/story\"/></entry></feed>";
    assert_eq!(
        find_links(feed, &base),
        ["https://news.example.net/story", "https://example.org/linked/2026/10/29/story"]
    );
}

#[test]
fn test_rss_extraction() {
    let slash = params("http://example.org/", "example.org", "");
    assert_eq!(extract_links(&format!("{XMLDECL}<link>http://example.org/article1/</link>"), &slash).len(), 1);
    // CDATA
    assert_eq!(
        extract_links(&format!("{XMLDECL}<link><![CDATA[http://example.org/article1/]]></link>"), &slash),
        ["http://example.org/article1/"]
    );
    // spaces
    let kurier = params("https://www.ak-kurier.de/", "ak-kurier.de", "");
    let feed = format!(
        "{XMLDECL}<link>\r\n    https://www.ak-kurier.de/akkurier/www/artikel/108815-sinfonisches-blasorchester-spielt-1500-euro-fuer-kinder-in-drk-krankenhaus-kirchen-ein    </link>"
    );
    assert_eq!(extract_links(&feed, &kurier).len(), 1);
    let own = params("http://example.org", "example.org", "http://example.org");
    assert!(extract_links(&format!("{XMLDECL}<link>http://example.org/</link>"), &own).is_empty());
    let bare = params("http://example.org", "example.org", "");
    assert!(extract_links(&format!("{XMLDECL}<link>https://example.org</link>"), &bare).is_empty());
    // malformed link is skipped
    let base = params("https://example.org", "example.org", "");
    assert_eq!(
        extract_links(&format!("{XMLDECL}<link>http://[::1</link><link>https://example.org/article1</link>"), &base),
        ["https://example.org/article1"]
    );
    let dwds = params("https://www.dwds.de", "dwds.de", "https://www.dwds.de");
    assert_eq!(
        extract_links(&format!("{XMLDECL}<link>/api/feed/themenglossar/Corona</link>"), &dwds),
        ["https://www.dwds.de/api/feed/themenglossar/Corona"]
    );
    // <link .../> tags in the HTML of an item do not make an RSS feed an Atom one
    for root in ["<rss version=\"2.0\">", "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">"] {
        let closing = if root.starts_with("<rss") { "</rss>" } else { "</rdf:RDF>" };
        let feed = format!(
            "{XMLDECL}<!-- generator -->{root}<channel><item><link>https://example.org/article1</link><description><![CDATA[<p>Hi</p><link rel=\"stylesheet\" href=\"https://example.org/style.css\">]]></description></item><item><link>https://example.org/article2</link></item></channel>{closing}"
        );
        assert_eq!(extract_links(&feed, &base), ["https://example.org/article1", "https://example.org/article2"]);
    }
    // the root is found in linear time, whatever precedes it
    assert!(has_rss_root("\u{feff} <?xml version='1.0'?>\n<!-- c --><!DOCTYPE rss><rss>"));
    assert!(!has_rss_root("<?xml version='1.0'?><feed>"));
    assert!(!has_rss_root("<!-- unclosed <rss>"));
    assert!(!has_rss_root(&format!("<?{}x", "?><?".repeat(50_000))));
    assert!(!has_rss_root(&format!("<!--{}x", "--><!--".repeat(50_000))));
    assert!(!extract_links(&resource("feed2.rss"), &base).is_empty());
}

#[test]
fn test_json_extraction() {
    let jsonfeed = params("https://www.jsonfeed.org", "jsonfeed.org", "");
    let page = r#"<html><meta><link rel="alternate" type="application/json" title="JSON Feed" href="https://www.jsonfeed.org/feed.json" />></meta><body/></html>"#;
    assert_eq!(determine_feed(page, &jsonfeed).len(), 1);
    assert!(extract_links("{/}", &jsonfeed).is_empty());
    let npr = params("https://npr.org", "npr.org", "");
    assert_eq!(extract_links(&resource("feed.json"), &npr).len(), 25);
    // id as a backup
    let base = params("https://example.org", "example.org", "");
    let feed = r#"{"version":"https:\/\/jsonfeed.org\/version\/1","items":[{"id":"https://www.example.org/1","title":"Test"}]}"#;
    assert_eq!(extract_links(feed, &base).len(), 1);
}

#[test]
fn test_json_feed_invalid_items_container() {
    let base = params("https://example.org", "example.org", "");
    for items in ["null", "false", "\"invalid\"", "{}"] {
        assert!(extract_links(&format!("{{\"items\": {items}}}"), &base).is_empty(), "{items}");
    }
}

#[test]
fn test_json_feed_skips_invalid_entries() {
    let base = params("https://example.org", "example.org", "");
    let feed = r#"{"items": [
        null, 42, "invalid", {},
        {"url": ["https://example.org/not-a-string"]},
        {"url": 123},
        {"url": "https://example.org/first"},
        {"url": false, "id": "https://example.org/second"}
    ]}"#;
    assert_eq!(extract_links(feed, &base), ["https://example.org/first", "https://example.org/second"]);
}

#[test]
fn test_feeds_helpers() {
    let network = Network::canned();
    let own = params("https://example.org", "example.org", "https://example.org");
    let (domain, baseurl) = get_hostinfo("https://example.org");
    assert_eq!(domain.as_deref(), Some(own.domain.as_str()));
    assert_eq!(baseurl, own.base);
    // empty page
    assert!(find_links("<feed></feed>", &own).is_empty());
    // nothing useful
    assert!(determine_feed("", &own).is_empty());
    assert!(
        determine_feed(r#"<html><link rel="alternate" type="application/rss+xml" href="http://[::1"/></html>"#, &own)
            .is_empty()
    );
    assert!(
        determine_feed(
            r#"<html><meta><link rel="alternate" type="application/rss+xml" title="Feed"/></meta><body/></html>"#,
            &own
        )
        .is_empty()
    );
    // useful
    for page in [
        r#"<html><meta><link rel="alternate" type="application/rss+xml" title="Feed" href="https://example.org/blog/feed/"/></meta><body/></html>"#,
        r#"<html><meta><link rel="alternate" type="application/atom+xml" title="Feed" href="https://example.org/blog/feed/"/></meta><body/></html>"#,
        r#"<html><meta><link rel="alternate" title="Feed" href="https://example.org/blog/feed/" type="application/atom+xml"/></meta><body/></html>"#,
        r#"<html><meta><link rel="alternate" title="Feed" href="https://example.org/blog/atom/"/></meta><body/></html>"#,
        r#"<html><meta><link rel="alternate" href="https://www.theguardian.com/international/rss" title="RSS" type="application/rss+xml"></meta><body/></html>"#,
    ] {
        assert_eq!(determine_feed(page, &own).len(), 1, "{page}");
    }
    // no comments wanted
    assert!(determine_feed(r#"<html><meta><link rel="alternate" type="application/rss+xml" title="Feed" href="https://example.org/blog/comments-feed/"/></meta><body/></html>"#, &own).is_empty());
    // invalid links
    let bare = params("example.org", "example.org", "https://example.org");
    assert!(determine_feed(r#"<html><meta><link rel="alternate" href="12345tralala" title="RSS" type="application/rss+xml"></meta><body/></html>"#, &bare).is_empty());
    // detecting in <a>-elements
    for (href, expected) in [
        ("https://example.org/feed.xml", "https://example.org/feed.xml"),
        ("https://example.org/feed.atom", "https://example.org/feed.atom"),
        ("https://example.org/rss", "https://example.org/rss"),
        ("https://example.org/feeds/posts/default/", "https://example.org/feeds/posts/default/"),
        ("?feed=rss", "https://example.org/?feed=rss"),
    ] {
        assert_eq!(
            determine_feed(&format!(r#"<html><body><a href="{href}"><body/></html>"#), &own),
            [expected],
            "{href}"
        );
    }
    assert_eq!(
        determine_feed(r#"<html><body><a href="https://www.test.org/cat/?feed=rss" /><body/></html>"#, &own).len(),
        1
    );
    // feed discovery
    assert!(search("http://", None).is_empty());
    assert!(search("https://httpbun.com/status/404", Some(0.0)).is_empty());
    // feed download and processing
    assert!(!search("https://www.w3.org/blog/feed/", Some(0.0)).is_empty());
    // web page (not a feed) -> discover feed via <link rel="alternate"> then fetch it
    assert_eq!(search("https://example.com/blog", Some(0.0)), ["https://example.com/blog/post-1"]);
    // several candidate feeds, paused in between
    network.log();
    assert_eq!(
        search("https://multi.example.com/", Some(0.5)),
        ["https://multi.example.com/post-1", "https://multi.example.com/post-2"]
    );
    assert_eq!(network.waits(), [0.5]);
    // web page that advertises no feed -> no usable feed links
    assert!(search("https://example.com/plain", Some(0.0)).is_empty());
    // Feedburner/Google links
    assert_eq!(
        handle_link_list(&["https://feedproxy.google.com/ABCD".to_owned()], &own),
        ["https://feedproxy.google.com/ABCD"]
    );
    // override failed checks
    assert_eq!(handle_link_list(&["https://feedburner.com/kat/1".to_owned()], &own), ["https://feedburner.com/kat/1"]);
    // diverging domain names
    assert!(handle_link_list(&["https://www.software.info/1".to_owned()], &own).is_empty());
    // Gnews
    let gnews = FeedParameters::new(
        "https://www.handelsblatt.com",
        "handelsblatt.com",
        "https://www.handelsblatt.com",
        false,
        Some("de"),
    );
    assert_eq!(probe_gnews(&gnews, None, &Config::default()), ["https://www.handelsblatt.com/article-1"]);
}

#[test]
fn test_determine_feed_type_normalization() {
    let own = params("https://example.org", "example.org", "https://example.org");
    let page = r#"<html><head><link rel="alternate" type="application/rss+xml; charset=UTF-8" href="/messy.xml"/><link rel="alternate" type="APPLICATION/ATOM+XML" href="/upper.xml"/></head><body/></html>"#;
    assert_eq!(determine_feed(page, &own), ["https://example.org/messy.xml", "https://example.org/upper.xml"]);
}

#[test]
fn test_determine_feed_rel_keywords() {
    let own = params("https://example.org", "example.org", "https://example.org");
    let page = concat!(
        "<html><head>",
        r#"<link rel="Alternate" type="application/rss+xml" href="/capital.xml"/>"#,
        r#"<link rel="ALTERNATE" type="application/rss+xml" href="/upper.xml"/>"#,
        r#"<link rel="alternate feed" type="application/atom+xml" href="/tokens.xml"/>"#,
        r#"<link rel=" alternate " type="application/rss+xml" href="/spaces.xml"/>"#,
        r#"<link rel="stylesheet" type="text/css" href="/style.css"/>"#,
        r#"<link rel="alternative" type="application/rss+xml" href="/not-a-keyword.xml"/>"#,
        "</head><body/></html>"
    );
    assert_eq!(
        determine_feed(page, &own),
        [
            "https://example.org/capital.xml",
            "https://example.org/upper.xml",
            "https://example.org/tokens.xml",
            "https://example.org/spaces.xml"
        ]
    );
}

#[test]
fn test_determine_feed_wp_json() {
    let base = params("https://example.org", "example.org", "");
    let page = concat!(
        "<html><head>",
        r#"<link rel="alternate" type="application/json" href="https://example.org/wp-json/wp/v2/posts/42"/>"#,
        r#"<link rel="alternate" type="application/json" href="https://example.org/?rest_route=/wp/v2/posts/42"/>"#,
        r#"<link rel="alternate" type="application/rss+xml" href="https://example.org/feed/"/>"#,
        r#"<link rel="alternate" type="application/feed+json" href="https://example.org/feed.json"/>"#,
        "</head><body/></html>"
    );
    assert_eq!(determine_feed(page, &base), ["https://example.org/feed/", "https://example.org/feed.json"]);
}

#[test]
fn test_try_homepage_forwards_args() {
    // the page cannot be downloaded: the home page is searched with the same external setting
    let network = Network::canned();
    let feed = format!(r#"{XMLDECL}<feed><entry><link href="https://other.example.net/story"/></entry></feed>"#);
    network.replace(Answer(move |url: &str| {
        (url == "https://example.org").then(|| Response::new(feed.clone().into_bytes(), 200, url))
    }));
    let found = find_feed_urls("https://example.org/missing/page", Some("en"), true, Some(9.0), &Config::default());
    assert_eq!(found, ["https://other.example.net/story"]);
    assert_eq!(network.waits(), [9.0]);
}

#[test]
fn test_sleep_time_defaults_to_config() {
    let network = Network::canned();
    network.answer_all(None);
    let mut config = Config::default();
    config.set("SLEEP_TIME", "10");
    find_feed_urls("https://example.org/sub/page", None, false, None, &config);
    assert_eq!(network.waits(), [10.0]);
    find_feed_urls("https://example.org/sub/page", None, false, Some(0.5), &config);
    assert_eq!(network.waits(), [0.5]);
}

#[test]
fn test_feed_links_decode_terminated_references() {
    let base = params("https://example.org", "example.org", "");
    for entity in ["&#38;", "&#038;", "&#x26;", "&amp;", "&"] {
        let encoded = format!("https://example.org/article?p=1{entity}section=fr");
        for feed in [
            format!(r#"<feed><entry><link href="{encoded}"/></entry></feed>"#),
            format!("<rss><channel><item><link>{encoded}</link></item></channel></rss>"),
            format!("{XMLDECL}<link>{encoded}</link>"),
        ] {
            assert_eq!(extract_links(&feed, &base), ["https://example.org/article?p=1&section=fr"], "{feed}");
        }
    }
}

#[test]
fn test_find_feed_urls_relative_links() {
    let network = Network::canned();
    for (id, case) in common::cases("feeds_tests", "test_find_feed_urls_relative_links") {
        let (url, head, feed_url, expected) = (
            common::string(&case["url"]),
            common::string(&case["head"]),
            common::string(&case["feed_url"]),
            common::string(&case["expected"]),
        );
        let pages: HashMap<String, String> = [
            (
                "https://example.org/blog/".to_owned(),
                format!("<html><head>{head}</head><body><p>posts</p></body></html>"),
            ),
            (
                feed_url,
                format!(
                    r#"{XMLDECL}<feed xmlns="http://www.w3.org/2005/Atom"><entry><link href="post-1"/></entry></feed>"#
                ),
            ),
        ]
        .into_iter()
        .collect();
        network.replace(Answer(move |link: &str| {
            pages.get(link).map(|page| Response::new(page.clone().into_bytes(), 200, link))
        }));
        assert_eq!(search(&url, Some(0.0)), [expected], "{id}");
    }
}

#[test]
fn test_feed_links_from_items_only() {
    let network = Network::canned();
    for (id, case) in common::cases("feeds_tests", "test_feed_links_from_items_only") {
        let feed = common::string(&case["feed"]);
        let expected: Vec<String> = serde_json::from_value(case["expected"].clone()).unwrap();
        network.answer_all(Some(&feed));
        assert_eq!(search("https://example.org/feed", Some(0.0)), expected, "{id}");
    }
}

#[test]
fn test_cli_behavior() {
    // the command line with a feed
    let network = Network::canned();
    let argv: Vec<String> = ["--list", "--feed", "https://example.org/feed.xml"].map(str::to_owned).to_vec();
    let feed = format!(
        r#"{XMLDECL}<feed xmlns="http://www.w3.org/2005/Atom"><entry><link href="https://example.org/a"/></entry></feed>"#
    );
    network.answer_all(Some(&feed));
    let out = Arc::new(Mutex::new(Vec::new()));
    let console = trafilatura::cli::Console::with_streams(
        Box::new(Shared(out.clone())),
        Box::new(std::io::sink()),
        Box::new(std::io::empty()),
    );
    assert_eq!(trafilatura::cli::run(&argv, &console), 0);
    assert_eq!(
        String::from_utf8_lossy(&out.lock().unwrap()).split_whitespace().collect::<Vec<_>>(),
        ["https://example.org/a"]
    );
    // a feed without links counts as an error
    network.answer_all(Some(&format!(r#"{XMLDECL}<feed xmlns="http://www.w3.org/2005/Atom"></feed>"#)));
    assert_eq!(trafilatura::cli::run(&argv, &console), 1);
}

/// A stream into a shared buffer.
struct Shared(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Shared {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
