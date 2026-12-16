//! The fork's tests/sitemaps_tests.py: sitemap links and the sitemap search.
//!
//! The network is the fork's canned one (`common::network`); a test that patches `fetch_url`,
//! `is_live_page` and `find_robots_sitemaps` gives a page map instead (`Pages`: every host live,
//! robots.txt absent unless given, the requests recorded). Python-only mechanics and what stands
//! for them here:
//! - the patched `sleep` and its recorded calls: the waits the network logs.
//! - the patched constants `MAX_SITEMAP_SIZE` and `MAX_LINKS`: `sitemap_search_sized` and
//!   `SitemapObject::max_links`.
//! - `trafilatura.settings.MAX_SITEMAPS_SEEN = 1`: the default bound was taken when the function
//!   was defined, so the second search of `test_whole` is the first one again.
//! - bytes or a lone surrogate as content (`TypeError`, `UnicodeEncodeError`): no Rust string
//!   holds either.

#![cfg(feature = "download")]

mod common;

use std::collections::HashMap;
use std::io::Write;

use common::network::{Network, Pages};
use trafilatura::config::Config;
use trafilatura::courlan::get_hostinfo;
use trafilatura::deduplication::is_similar_domain;
use trafilatura::downloads::Response;
use trafilatura::sitemaps::{
    MAX_SITEMAPS_SEEN, SitemapObject, extract_robots_sitemaps, find_robots_sitemaps, is_plausible_sitemap,
    parse_sitemap, sitemap_search, sitemap_search_sized,
};

fn resource(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/data/resources/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn search(url: &str) -> Vec<String> {
    sitemap_search(url, None, false, Some(0.0), MAX_SITEMAPS_SEEN, &Config::default(), None)
}

fn object(base: &str, domain: &str, sitemaps: &[&str], lang: Option<&str>) -> SitemapObject {
    SitemapObject::new(
        base,
        domain,
        sitemaps.iter().map(|url| (*url).to_owned()).collect(),
        lang,
        false,
        Config::default(),
    )
}

fn pages(entries: &[(&str, String)]) -> Vec<(String, String)> {
    entries.iter().map(|(url, body)| ((*url).to_owned(), body.clone())).collect()
}

#[test]
fn test_search() {
    let _network = Network::canned();
    for url in ["12345", "12345.xml.gz", "https://1.net/sitemap.xml.gz", "https://bogusdomain.net/"] {
        assert!(search(url).is_empty(), "{url}");
    }
}

#[test]
fn test_search_returns_sorted_unique_urls() {
    let network = Network::canned();
    for (nested, plain_text) in [(false, false), (true, false), (false, true)] {
        let root =
            if nested || !plain_text { "https://example.org/sitemap.xml" } else { "https://example.org/sitemap" };
        let first = ["https://example.org/b", "https://example.org/a", "https://example.org/b"];
        let second = ["https://example.org/b", "https://example.org/c"];
        let content = |urls: &[&str]| {
            if plain_text {
                urls.join("\n")
            } else {
                format!(
                    "<urlset>{}</urlset>",
                    urls.iter().map(|url| format!("<url><loc>{url}</loc></url>")).collect::<String>()
                )
            }
        };
        let mut expected = vec!["https://example.org/a", "https://example.org/b"];
        let map = if nested {
            expected.push("https://example.org/c");
            pages(&[
                (
                    root,
                    "<sitemapindex><sitemap><loc>https://example.org/sitemap-a.xml</loc></sitemap><sitemap><loc>https://example.org/sitemap-b.xml</loc></sitemap></sitemapindex>".to_owned(),
                ),
                ("https://example.org/sitemap-a.xml", content(&first)),
                ("https://example.org/sitemap-b.xml", content(&second)),
            ])
        } else {
            pages(&[(root, content(&first))])
        };
        network.replace(Pages::new(map).0);
        assert_eq!(search(root), expected, "{nested} {plain_text}");
    }
}

#[test]
fn test_sitemap_size_limit() {
    let network = Network::canned();
    // a small sitemap limit (10 KB) and download cap (5 KB) as in the fork's test
    for (size, config_max, expected) in
        [(7_500usize, None::<usize>, 100), (15_000, None, 0), (7_500, Some(1_000), 100), (15_000, Some(20_000), 100)]
    {
        let url = "https://example.org/sitemap.xml.gz";
        let mut config = Config::default();
        let cap = config_max.unwrap_or(5_000);
        config.set("MAX_FILE_SIZE", &cap.to_string());
        let padding = size.saturating_sub(100 * 45) / 100;
        let xml = format!(
            "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">{}</urlset>",
            (0..100)
                .map(|i| format!("<url><loc>https://example.org/{i}-{}</loc></url>", "a".repeat(padding)))
                .collect::<String>()
        );
        assert!(xml.len() >= size);
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(xml.as_bytes()).unwrap();
        let payload = encoder.finish().unwrap();
        network.replace(common::network::Answer(move |link: &str| Some(Response::new(payload.clone(), 200, link))));
        let found = sitemap_search_sized(url, None, false, Some(0.0), MAX_SITEMAPS_SEEN, &config, 10_000, None);
        assert_eq!(found.len(), expected, "{size} {config_max:?}");
        // the caller's config is never changed by the raised limit
        assert_eq!(config.get_int("MAX_FILE_SIZE"), Some(cap as i64));
    }
    assert_eq!(Config::default().get_int("MAX_FILE_SIZE"), Some(20_000_000));
}

#[test]
fn test_location_kind_comes_from_xml_structure() {
    let network = Network::canned();
    for namespace in ["", " xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\""] {
        for index in [false, true] {
            let root = "https://example.org/sitemap.xml";
            let page = "https://example.org/article.xml";
            let nested = "https://example.org/custom-map";
            let page_map = format!("<urlset{namespace}><url><loc>{page}</loc></url></urlset>");
            let map = if index {
                pages(&[
                    (root, format!("<sitemapindex{namespace}><sitemap><loc>{nested}</loc></sitemap></sitemapindex>")),
                    (nested, page_map),
                ])
            } else {
                pages(&[(root, page_map)])
            };
            let (transport, requested) = Pages::new(map);
            network.replace(transport);
            assert_eq!(search(root), [page]);
            let fetched: Vec<String> =
                requested.lock().unwrap().iter().filter(|url| !url.ends_with("robots.txt")).cloned().collect();
            assert_eq!(fetched, if index { vec![root, nested] } else { vec![root] }, "{namespace} {index}");
        }
    }
}

#[test]
fn test_parse_sitemap_without_fetching() {
    let url = "https://example.org/sitemap.xml";
    let content = "\u{feff} \n<urlset><url><loc>https://example.org/en/a</loc></url><url><loc>https://example.org/de/b</loc></url><url><loc>https://example.org/en/a</loc></url><url><loc>https://otherdomain.net/en/c</loc></url></urlset>";
    assert_eq!(
        parse_sitemap(content, url, None, false, None),
        ["https://example.org/de/b", "https://example.org/en/a"]
    );
    assert_eq!(
        parse_sitemap(content, url, Some("en"), true, None),
        ["https://example.org/en/a", "https://otherdomain.net/en/c"]
    );
    let index = "<sitemapindex><sitemap><loc>https://example.org/part.xml</loc></sitemap></sitemapindex>";
    assert_eq!(parse_sitemap(index, url, None, false, None), ["https://example.org/part.xml"]);
    assert_eq!(
        parse_sitemap("https://example.org/a", "https://example.org/sitemap.txt", None, false, None),
        ["https://example.org/a"]
    );
}

#[test]
fn test_leading_whitespace_before_sitemap() {
    let network = Network::canned();
    for prefix in ["\n", "  \r\n", "\u{feff}", "\u{feff}\n"] {
        let url = "https://example.org/sitemap.xml";
        let content = format!(
            "{prefix}<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><url><loc>https://example.org/a</loc></url></urlset>"
        );
        assert!(is_plausible_sitemap(url, Some(&content)));
        assert!(!is_plausible_sitemap(url, Some(&format!("{prefix}<!DOCTYPE html><html><body/></html>"))));
        network.replace(Pages::new(pages(&[(url, content)])).0);
        assert_eq!(search(url), ["https://example.org/a"], "{prefix:?}");
    }
}

#[test]
fn test_plain_text_sitemap_html_and_quotes() {
    let html = format!(
        "<!DOCTYPE html>\n<!-- {} -->\n<html><body><a href='https://example.org/page'>Page</a></body></html>",
        "x".repeat(150)
    );
    assert!(!is_plausible_sitemap("https://example.org/sitemap", Some(&html)));
    assert!(!is_plausible_sitemap("https://example.org/sitemap", Some(&html.to_lowercase())));
    assert!(parse_sitemap(&html, "https://example.org/sitemap", None, false, None).is_empty());
    let url = "https://example.org/sitemap.txt";
    assert_eq!(parse_sitemap("'https://example.org/page'", url, None, false, None), ["https://example.org/page"]);
    assert_eq!(
        parse_sitemap("https://example.org/it's-here\n", url, None, false, None),
        ["https://example.org/it%27s-here"]
    );
}

#[test]
fn test_explicit_sitemap_urls() {
    let network = Network::canned();
    for url in [
        "https://example.org/sitemap.xml?page=1",
        "https://example.org/sitemap.xml/",
        "https://example.org/sitemap/index",
        "https://example.org/sitemap.txt",
    ] {
        let content = if url.ends_with(".txt") {
            "https://example.org/a\n".to_owned()
        } else {
            "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><url><loc>https://example.org/a</loc></url></urlset>".to_owned()
        };
        network.replace(Pages::new(pages(&[(url, content)])).0);
        assert_eq!(search(url), ["https://example.org/a"], "{url}");
    }
}

#[test]
fn test_parse_sitemap_invalid_input() {
    assert!(
        parse_sitemap("<urlset><url><loc>https://example.org/a</loc></url></urlset>", "invalid-url", None, false, None)
            .is_empty()
    );
}

fn sitemap_lang_case(test: &str) {
    for (id, case) in common::cases("sitemaps_tests", test) {
        let entries = common::string(&case["entries"]);
        let root = case.get("root").and_then(|root| root.as_str()).unwrap_or("urlset");
        let lang = common::string(&case["target_lang"]);
        let expected: Vec<String> = serde_json::from_value(case["expected"].clone()).unwrap();
        let content = format!(
            "<{root} xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" xmlns:xhtml=\"http://www.w3.org/1999/xhtml\">{entries}</{root}>"
        );
        assert_eq!(
            parse_sitemap(&content, "https://example.org/sitemap.xml", Some(&lang), false, None),
            expected,
            "{id}"
        );
    }
}

#[test]
fn test_parse_sitemap_hreflang_one_link_per_entry() {
    sitemap_lang_case("test_parse_sitemap_hreflang_one_link_per_entry");
}

#[test]
fn test_parse_sitemap_hreflang_fallback() {
    sitemap_lang_case("test_parse_sitemap_hreflang_fallback");
}

#[test]
fn test_parse_sitemap_loc_outside_entry() {
    let content = "<urlset><loc>https://example.org/a</loc></urlset>";
    assert_eq!(parse_sitemap(content, "https://example.org/sitemap.xml", None, false, None), ["https://example.org/a"]);
}

#[test]
fn test_extraction() {
    // link handling
    let (url, domain, baseurl) = ("https://www.sitemaps.org/sitemap.xml", "sitemaps.org", "https://www.sitemaps.org");
    let mut sitemap = object(baseurl, domain, &[], None);
    sitemap.handle_link(url, None, false);
    assert_eq!(sitemap.sitemap_urls.len(), 1);
    assert!(sitemap.urls.is_empty());
    // same URL
    let mut sitemap = object(baseurl, domain, &[url], None);
    sitemap.current_url = url.to_owned();
    sitemap.handle_link(url, None, false);
    assert_eq!(sitemap.sitemap_urls.len(), 1);
    assert!(sitemap.urls.is_empty());
    // malformed links
    for link in ["http://[::1", "https://mydomain"] {
        let mut sitemap = object("https://example.org", "example.org", &["https://example.org/sitemap.xml"], None);
        sitemap.handle_link(link, None, false);
        assert_eq!(sitemap.sitemap_urls.len(), 1);
        assert!(sitemap.urls.is_empty(), "{link}");
    }
    let mut sitemap = object("https://example.org", "example.org", &["https://example.org/sitemap.xml"], None);
    sitemap.handle_link("https://mydomain.wordpress.com/1", None, false);
    assert_eq!(sitemap.urls, ["https://mydomain.wordpress.com/1"]);
    let mut sitemap =
        object("https://programtalk.com", "programtalk.com", &["https://programtalk.com/sitemap.xml"], None);
    let java =
        "http://programtalk.com/java-api-usage-examples/org.apache.xml.security.stax.securityEvent.SecurityEvent";
    sitemap.handle_link(java, None, false);
    assert_eq!(sitemap.sitemap_urls.len(), 1);
    assert_eq!(sitemap.urls, [java]);
    // similar domain names
    assert!(!is_similar_domain("kleins-weindepot.de", "eurosoft.net"));
    assert!(is_similar_domain("kleins-weindepot.de", "weindepot.info"));
    assert!(is_similar_domain("airport-frankfurt.de", "frankfurt-airport.com"));
    // subdomain vs. domain
    let (domain, baseurl) = get_hostinfo("https://de.sitemaps.org/sitemap.xml");
    let mut sitemap = object(&baseurl, &domain.unwrap(), &[], None);
    sitemap.handle_link("https://de.sitemaps.org/1", None, false);
    assert!(sitemap.sitemap_urls.is_empty());
    assert_eq!(sitemap.urls, ["https://de.sitemaps.org/1"]);
    // diverging domains
    let (domain, baseurl) = get_hostinfo("https://example.org/sitemap.xml");
    let domain = domain.unwrap();
    let mut sitemap = object(&baseurl, &domain, &["https://example.org/sitemap.xml"], None);
    sitemap.handle_link("https://www.software.info/1", None, false);
    assert_eq!(sitemap.sitemap_urls.len(), 1);
    assert!(sitemap.urls.is_empty());
    // safety belts
    assert!(!is_plausible_sitemap("http://example.org/sitemap.xml.gz", None));
    assert!(!is_plausible_sitemap("http://example.org/sitemap.xml", Some("ABC")));
    assert!(!is_plausible_sitemap("http://test.org/sitemap.xml", Some("<!DOCTYPE html><html><body/></html>")));
    assert!(!is_plausible_sitemap("http://test.org/sitemap", Some("<!DOCTYPE html><html><body/></html>")));
    // invalid
    let mut sitemap = object(&baseurl, &domain, &[], None);
    sitemap.content = "<html>\n</html>".to_owned();
    sitemap.extract_sitemap_links();
    assert!(sitemap.sitemap_urls.is_empty() && sitemap.urls.is_empty());
    // parsing a file
    let teststring = resource("sitemap.xml");
    assert!(is_plausible_sitemap("http://sitemaps.org/sitemap.xml", Some(&teststring)));
    let mut sitemap = object("http://www.sitemaps.org", "sitemaps.org", &[], None);
    sitemap.content = teststring;
    sitemap.extract_sitemap_links();
    assert!(sitemap.sitemap_urls.is_empty());
    assert_eq!(sitemap.urls.len(), 84);
    // nested sitemaps
    let url = "http://www.example.com/sitemap.xml";
    let mut sitemap = object("http://www.example.com", "example.com", &[url], None);
    sitemap.content = resource("sitemap2.xml");
    sitemap.extract_sitemap_links();
    assert_eq!(
        sitemap.sitemap_urls,
        [
            "http://www.example.com/sitemap.xml",
            "http://www.example.com/sitemap1.xml.gz",
            "http://www.example.com/sitemap2.xml.gz"
        ]
    );
    assert!(sitemap.urls.is_empty());
    // hreflang
    let mut sitemap = object("https://test.org/", "test.org", &[], Some("en"));
    sitemap.content = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><urlset><url><loc>http://www.test.org/english/page.html</loc></url></urlset>".to_owned();
    sitemap.process();
    assert!(sitemap.sitemap_urls.is_empty());
    assert_eq!(sitemap.urls, ["http://www.test.org/english/page.html"]);
    let hreflang = resource("sitemap-hreflang.xml");
    let mut sitemap = object("http://www.example.com", "example.com", &[], Some("de"));
    sitemap.current_url = url.to_owned();
    sitemap.content = hreflang.clone();
    sitemap.process();
    assert_eq!(sitemap.sitemap_urls, ["http://www.example.com/sitemap-de.xml.gz"]);
    assert!(!sitemap.urls.is_empty());
    assert!(!sitemap.urls.iter().any(|link| link == "http://www.example.com/english/page.html"));
    let mut sitemap = object("http://www.example.com", "example.com", &[], Some("de)|(."));
    sitemap.current_url = url.to_owned();
    sitemap.content = hreflang;
    sitemap.process();
    assert_eq!(sitemap.sitemap_urls, ["http://www.example.com/sitemap2.xml.gz"]);
    // GZ-compressed sitemaps
    let gz = std::fs::read(format!("{}/tests/data/resources/sitemap.xml.gz", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let teststring = trafilatura::decoding::decode_file(&gz, None);
    assert!(is_plausible_sitemap("http://example.org/sitemap.xml.gz", Some(&teststring)));
    let mut sitemap =
        object("https://www.sitemaps.org", "sitemaps.org", &["https://www.sitemaps.org/sitemap.xml"], None);
    sitemap.content = teststring.clone();
    sitemap.extract_sitemap_links();
    assert_eq!(sitemap.sitemap_urls.len(), 1);
    assert_eq!(sitemap.urls.len(), 84);
    assert!(is_plausible_sitemap("http://example.org/sitemap.xml.gz?value=1", Some(&teststring)));
    // TXT links
    let content = "Tralala\nhttps://test.org/1\nhttps://test.org/2";
    assert!(is_plausible_sitemap("http://example.org/sitemap", Some(content)));
    let mut sitemap = object("https://test.org/", "test.org", &[], None);
    sitemap.content = content.to_owned();
    sitemap.process();
    assert!(sitemap.sitemap_urls.is_empty());
    assert_eq!(sitemap.urls, ["https://test.org/1", "https://test.org/2"]);
    // TXT links + language
    let mut sitemap = object("https://test.org/", "test.org", &[], Some("en"));
    sitemap.content = "Tralala\nhttps://test.org/en/1\nhttps://test.org/en/2\nhttps://test.org/es/3".to_owned();
    sitemap.process();
    assert_eq!(sitemap.urls, ["https://test.org/en/1", "https://test.org/en/2"]);
    // XML sitemap with matching hreflang links
    let mut sitemap = object("https://example.org", "example.org", &[], Some("de"));
    sitemap.current_url = "https://example.org/sitemap.xml".to_owned();
    sitemap.content = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" xmlns:xhtml=\"http://www.w3.org/1999/xhtml\"><url><loc>https://example.org/page</loc><xhtml:link rel=\"alternate\" hreflang=\"de\" href=\"https://example.org/de/page\"/></url></urlset>".to_owned();
    sitemap.process();
    assert_eq!(sitemap.urls, ["https://example.org/de/page"]);
}

#[test]
fn test_robotstxt() {
    let _network = Network::canned();
    let config = Config::default();
    assert!(find_robots_sitemaps("https://http.org", &config).is_empty());
    let baseurl = "https://httpbun.com";
    assert!(find_robots_sitemaps(baseurl, &config).is_empty());
    assert!(extract_robots_sitemaps(Some("# test"), baseurl, &config).is_empty());
    assert!(extract_robots_sitemaps(Some(&"# test".repeat(10000)), baseurl, &config).is_empty());
    assert_eq!(
        extract_robots_sitemaps(Some("sitemap: https://example.org/sitemap.xml"), baseurl, &config),
        ["https://example.org/sitemap.xml"]
    );
    assert_eq!(
        extract_robots_sitemaps(Some("sitemap: http://[::1\nsitemap: /sitemap.xml"), baseurl, &config),
        ["https://httpbun.com/sitemap.xml"]
    );
    // robots.txt files above 10000 characters are still read
    let long_robots =
        format!("User-agent: *\n{}Sitemap: https://example.org/sitemap.xml\n", "Disallow: /private/\n".repeat(600));
    assert!(long_robots.len() > 10000);
    assert_eq!(extract_robots_sitemaps(Some(&long_robots), baseurl, &config), ["https://example.org/sitemap.xml"]);
}

#[test]
fn test_sitemap_index_with_target_lang() {
    let network = Network::canned();
    let map = pages(&[
        ("https://example.org/robots.txt", "Sitemap: https://example.org/sitemap_index.xml\n".to_owned()),
        (
            "https://example.org/sitemap_index.xml",
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><sitemapindex><sitemap><loc>https://example.org/sub1.xml</loc></sitemap><sitemap><loc>https://example.org/sub2.xml</loc></sitemap></sitemapindex>".to_owned(),
        ),
        ("https://example.org/sub1.xml", "<?xml version=\"1.0\" encoding=\"UTF-8\"?><urlset><url><loc>https://example.org/de/a1.html</loc></url><url><loc>https://example.org/de/a2.html</loc></url></urlset>".to_owned()),
        ("https://example.org/sub2.xml", "<?xml version=\"1.0\" encoding=\"UTF-8\"?><urlset><url><loc>https://example.org/de/b1.html</loc></url><url><loc>https://example.org/de/b2.html</loc></url></urlset>".to_owned()),
    ]);
    let expected = [
        "https://example.org/de/a1.html",
        "https://example.org/de/a2.html",
        "https://example.org/de/b1.html",
        "https://example.org/de/b2.html",
    ];
    network.replace(Pages::new(map.clone()).0);
    let mut found = search("https://example.org");
    found.sort();
    assert_eq!(found, expected);
    network.replace(Pages::new(map).0);
    let mut found = sitemap_search(
        "https://example.org",
        Some("de"),
        false,
        Some(0.0),
        MAX_SITEMAPS_SEEN,
        &Config::default(),
        None,
    );
    found.sort();
    assert_eq!(found, expected);
}

#[test]
fn test_subpage_filter_ignores_scheme_and_www() {
    let network = Network::canned();
    for search_url in ["https://example.org/blog", "http://example.org/blog", "https://www.example.org/blog"] {
        for host in ["https://example.org", "https://www.example.org", "http://www.example.org"] {
            let wanted = [format!("{host}/blog/a"), format!("{host}/blog/sub/b")];
            let body = format!(
                "<urlset>{}</urlset>",
                [wanted[0].clone(), wanted[1].clone(), format!("{host}/news/c")]
                    .iter()
                    .map(|url| format!("<url><loc>{url}</loc></url>"))
                    .collect::<String>()
            );
            let base = get_hostinfo(search_url).1;
            network.replace(Pages::new([(format!("{base}/sitemap.xml"), body)]).0);
            assert_eq!(search(search_url), wanted, "{search_url} {host}");
        }
    }
}

#[test]
fn test_subpage_filter_keeps_other_hosts_out() {
    let network = Network::canned();
    let urls = [
        "https://www.example.org/blog/a",
        "https://other.org/blog/b",
        "https://notexample.org/blog/c",
        "https://blog.example.org/blog/d",
    ];
    let body = format!(
        "<urlset>{}</urlset>",
        urls.iter().map(|url| format!("<url><loc>{url}</loc></url>")).collect::<String>()
    );
    network.replace(Pages::new([("https://example.org/sitemap.xml".to_owned(), body)]).0);
    let found =
        sitemap_search("https://example.org/blog", None, true, Some(0.0), MAX_SITEMAPS_SEEN, &Config::default(), None);
    assert_eq!(found, ["https://www.example.org/blog/a"]);
}

#[test]
fn test_lang_filter_before_cleaning() {
    let mut sitemap = object("https://www.sitemaps.org", "sitemaps.org", &[], Some("de"));
    sitemap.handle_link("https://www.sitemaps.org/da/", None, false);
    sitemap.handle_link("https://www.sitemaps.org/da/faq.html", None, false);
    assert!(sitemap.urls.is_empty());
    sitemap.handle_link("https://www.sitemaps.org/de/faq.html", None, false);
    assert_eq!(sitemap.urls, ["https://www.sitemaps.org/de/faq.html"]);
}

#[test]
fn test_guess_order() {
    let network = Network::canned();
    let (transport, requested) = Pages::new(Vec::<(String, String)>::new());
    network.replace(transport);
    search("https://example.org");
    let requested = requested.lock().unwrap();
    assert_eq!(requested[0], "https://example.org/robots.txt");
    assert_eq!(requested[1], "https://example.org/sitemap.xml");
}

#[test]
fn test_stop_guessing_after_a_sitemap_yields_links() {
    let network = Network::canned();
    let base = "https://example.org";
    type Case<'a> = (&'a str, Vec<(&'a str, Vec<&'a str>)>, Vec<&'a str>, Vec<&'a str>);
    let cases: Vec<Case> = vec![
        ("", vec![("sitemap.xml", vec!["a"]), ("sitemap.xml.gz", vec!["b"])], vec!["sitemap.xml"], vec!["a"]),
        ("", vec![("sitemap.xml.gz", vec!["b"])], vec!["sitemap.xml", "sitemap.xml.gz"], vec!["b"]),
        (
            "",
            vec![
                ("sitemap.xml", vec!["part-a.xml", "part-b.xml"]),
                ("part-a.xml", vec!["a"]),
                ("part-b.xml", vec!["b"]),
            ],
            vec!["sitemap.xml", "part-b.xml", "part-a.xml"],
            vec!["a", "b"],
        ),
        (
            "",
            vec![("sitemap.xml", vec!["sitemap.xml.gz"]), ("sitemap", vec!["a"])],
            vec!["sitemap.xml", "sitemap.xml.gz", "sitemap"],
            vec!["a"],
        ),
        (
            "/blog",
            vec![("sitemap.xml", vec!["news/a"]), ("sitemap.xml.gz", vec!["blog/b"])],
            vec!["sitemap.xml", "sitemap.xml.gz"],
            vec!["blog/b"],
        ),
    ];
    for (start, maps, fetched, expected) in cases {
        let mut map: HashMap<String, String> = HashMap::new();
        for (path, entries) in &maps {
            let sitemap = entries[0].ends_with(".xml") || entries[0].ends_with(".xml.gz");
            let (root, tag) = if sitemap { ("sitemapindex", "sitemap") } else { ("urlset", "url") };
            let locations: String =
                entries.iter().map(|entry| format!("<{tag}><loc>{base}/{entry}</loc></{tag}>")).collect();
            map.insert(format!("{base}/{path}"), format!("<{root}>{locations}</{root}>"));
        }
        let (transport, requested) = Pages::new(map);
        network.replace(transport);
        network.log();
        let found = sitemap_search(
            &format!("{base}{start}"),
            None,
            false,
            Some(0.25),
            MAX_SITEMAPS_SEEN,
            &Config::default(),
            None,
        );
        assert_eq!(found, expected.iter().map(|page| format!("{base}/{page}")).collect::<Vec<_>>(), "{maps:?}");
        let requested: Vec<String> =
            requested.lock().unwrap().iter().filter(|url| !url.ends_with("robots.txt")).cloned().collect();
        assert_eq!(requested, fetched.iter().map(|path| format!("{base}/{path}")).collect::<Vec<_>>(), "{maps:?}");
        assert_eq!(network.waits(), vec![0.25; fetched.len() - 1], "{maps:?}");
    }
}

#[test]
fn test_whole() {
    let _network = Network::canned();
    let found = sitemap_search("https://www.sitemaps.org", Some("de"), false, Some(0.0), 1, &Config::default(), None);
    assert_eq!(found.len(), 8);
    let found = sitemap_search(
        "https://www.sitemaps.org",
        Some("de"),
        false,
        Some(0.0),
        MAX_SITEMAPS_SEEN,
        &Config::default(),
        None,
    );
    assert_eq!(found.len(), 8);
}

#[test]
fn test_sitemap_namespaces() {
    for prefix in ["", "sm:", "site-map:"] {
        for declaration in ["", "<?xml version=\"1.0\" encoding=\"UTF-8\"?>"] {
            for index in [false, true] {
                let (root, child) = if index { ("sitemapindex", "sitemap") } else { ("urlset", "url") };
                let namespace = format!(
                    "xmlns{}=\"http://www.sitemaps.org/schemas/sitemap/0.9\"",
                    if prefix.is_empty() { String::new() } else { format!(":{}", &prefix[..prefix.len() - 1]) }
                );
                let url = if index { "https://example.org/nested.xml" } else { "https://example.org/page" };
                let mut sitemap = object("https://example.org", "example.org", &[], None);
                sitemap.current_url = "https://example.org/sitemap.xml".to_owned();
                sitemap.content = format!(
                    "{declaration}<{prefix}{root} {namespace}><{prefix}{child}><{prefix}loc><![CDATA[{url}]]></{prefix}loc></{prefix}{child}></{prefix}{root}>"
                );
                sitemap.process();
                let expected: (Vec<&str>, Vec<&str>) = if index { (vec![url], vec![]) } else { (vec![], vec![url]) };
                assert_eq!(
                    (sitemap.sitemap_urls.clone(), sitemap.urls.clone()),
                    (
                        expected.0.iter().map(|s| s.to_string()).collect(),
                        expected.1.iter().map(|s| s.to_string()).collect()
                    ),
                    "{prefix} {declaration} {index}"
                );
            }
        }
    }
}

#[test]
fn test_sitemap_namespace_scope() {
    let mut sitemap = object("https://example.org", "example.org", &[], None);
    sitemap.current_url = "https://example.org/sitemap.xml".to_owned();
    sitemap.content = "<s:urlset xmlns:s=\"http://www.sitemaps.org/schemas/sitemap/0.9\" xmlns:image=\"urn:image\"><s:url><s:loc>https://example.org/page</s:loc><image:loc>https://example.org/image</image:loc><s:loc xmlns:s=\"urn:other\">https://example.org/other</s:loc></s:url></s:urlset>".to_owned();
    sitemap.process();
    assert_eq!(sitemap.urls, ["https://example.org/page"]);
}

#[test]
fn test_sitemap_namespace_variants() {
    for namespace in [
        "http://www.google.com/schemas/sitemap/0.84",
        "https://www.sitemaps.org/schemas/sitemap/0.9",
        "http://www.sitemaps.org/schemas/sitemap/0.9/",
        "http://www.sitemaps.org/schemas/sitemap/0.90",
    ] {
        for prefix in ["", "sm:"] {
            for index in [false, true] {
                let (root, child) = if index { ("sitemapindex", "sitemap") } else { ("urlset", "url") };
                let url = if index { "https://example.org/nested.xml" } else { "https://example.org/page" };
                let declaration =
                    if prefix.is_empty() { String::new() } else { format!(":{}", &prefix[..prefix.len() - 1]) };
                let mut sitemap = object("https://example.org", "example.org", &[], None);
                sitemap.current_url = "https://example.org/sitemap.xml".to_owned();
                sitemap.content = format!(
                    "<{prefix}{root} xmlns{declaration}=\"{namespace}\" xmlns:image=\"http://www.google.com/schemas/sitemap-image/1.1\"><{prefix}{child}><{prefix}loc>{url}</{prefix}loc><image:image><image:loc>https://example.org/image.jpg</image:loc></image:image></{prefix}{child}></{prefix}{root}>"
                );
                sitemap.process();
                if index {
                    assert_eq!(
                        (sitemap.sitemap_urls.clone(), sitemap.urls.len()),
                        (vec![url.to_owned()], 0),
                        "{namespace} {prefix}"
                    );
                } else {
                    assert_eq!(
                        (sitemap.sitemap_urls.len(), sitemap.urls.clone()),
                        (0, vec![url.to_owned()]),
                        "{namespace} {prefix}"
                    );
                }
            }
        }
    }
}

#[test]
fn test_sitemap_locations_do_not_expand_entities() {
    for location in ["&external;", "https://example.org/&external;", "https://example.org/<nested/>"] {
        let mut sitemap = object("https://example.org", "example.org", &[], None);
        sitemap.content = format!(
            "<!DOCTYPE urlset [<!ENTITY external SYSTEM \"file:///not-a-sitemap-resource\">]><urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><url><loc>{location}</loc></url></urlset>"
        );
        sitemap.extract_sitemap_links();
        assert!(sitemap.urls.is_empty(), "{location}");
    }
}

#[test]
fn test_sitemap_locations_ignore_surrounding_whitespace() {
    for index in [false, true] {
        for location in ["\n    {url}\n  ", " {url}", "{url}\t", "\n  <![CDATA[{url}]]>\n"] {
            let (root, child) = if index { ("sitemapindex", "sitemap") } else { ("urlset", "url") };
            let url = if index { "https://example.org/nested.xml" } else { "https://example.org/page" };
            let mut sitemap = object("https://example.org", "example.org", &[], None);
            sitemap.content = format!(
                "<{root} xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><{child}><loc>{}</loc></{child}></{root}>",
                location.replace("{url}", url)
            );
            sitemap.extract_sitemap_links();
            if index {
                assert_eq!(sitemap.sitemap_urls, [url], "{location:?}");
            } else {
                assert_eq!(sitemap.urls, [url], "{location:?}");
            }
        }
    }
}

#[test]
fn test_sitemap_namespace_link_limit() {
    let mut sitemap = object("https://example.org", "example.org", &[], None);
    sitemap.max_links = 1;
    sitemap.content = "<s:urlset xmlns:s=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><s:url><s:loc>https://example.org/first?a=1&amp;b=2</s:loc></s:url><s:url><s:loc>https://example.org/second</s:loc></s:url></s:urlset>".to_owned();
    sitemap.extract_sitemap_links();
    assert_eq!(sitemap.urls, ["https://example.org/first?a=1&b=2"]);
}

#[test]
fn test_sitemap_xml_without_a_root_is_ignored() {
    for content in ["", "not an XML document"] {
        let mut sitemap = object("https://example.org", "example.org", &[], None);
        sitemap.content = content.to_owned();
        sitemap.extract_sitemap_links();
        assert!(sitemap.urls.is_empty() && sitemap.sitemap_urls.is_empty(), "{content}");
    }
}

#[test]
fn test_sleep_time_defaults_to_config() {
    let network = Network::canned();
    let robots = "Sitemap: https://example.org/a.xml\nSitemap: https://example.org/b.xml\n".to_owned();
    let mut config = Config::default();
    config.set("SLEEP_TIME", "10");
    network.replace(Pages::new([("https://example.org/robots.txt".to_owned(), robots.clone())]).0);
    network.log();
    sitemap_search("https://example.org", None, false, None, MAX_SITEMAPS_SEEN, &config, None);
    assert_eq!(network.waits(), [10.0]);
    network.replace(Pages::new([("https://example.org/robots.txt".to_owned(), robots)]).0);
    sitemap_search("https://example.org", None, false, Some(0.5), MAX_SITEMAPS_SEEN, &config, None);
    assert_eq!(network.waits(), [0.5]);
}

/// Sitemap entries as (location, lastmod) pairs, lastmod None for an undated entry.
fn dated_entries(tag: &str, entries: &[(String, Option<&str>)], prefix: &str) -> String {
    entries
        .iter()
        .map(|(location, lastmod)| {
            let lastmod = lastmod.map(|day| format!("<{prefix}lastmod>{day}</{prefix}lastmod>")).unwrap_or_default();
            format!("<{prefix}{tag}><{prefix}loc>{location}</{prefix}loc>{lastmod}</{prefix}{tag}>")
        })
        .collect()
}

const DATED: [(&str, Option<&str>); 6] = [
    ("old", Some("2023-11-26")),
    ("new", Some("2026-11-20T12:47:21+00:00")),
    ("same-day", Some("2026-11-01")),
    ("undated", None),
    ("unreadable", Some("last week")),
    ("partial", Some("2026-11")),
];

fn since() -> Option<chrono::NaiveDate> {
    Some(trafilatura::sitemaps::parse_since("2026-11-01").unwrap())
}

#[test]
fn test_parse_sitemap_since() {
    // entries modified before `since` are skipped, undated and unreadable ones are kept
    let url = "https://example.org/sitemap.xml";
    for (namespace, prefix) in [
        ("", ""),
        (r#" xmlns="http://www.sitemaps.org/schemas/sitemap/0.9""#, ""),
        (r#" xmlns:sm="http://www.google.com/schemas/sitemap/0.84""#, "sm:"),
    ] {
        for index in [false, true] {
            let (root, tag, ext) = if index { ("sitemapindex", "sitemap", ".xml") } else { ("urlset", "url", "") };
            let entries: Vec<(String, Option<&str>)> =
                DATED.iter().map(|(name, lastmod)| (format!("https://example.org/{name}{ext}"), *lastmod)).collect();
            let content =
                format!("<{prefix}{root}{namespace}>{}</{prefix}{root}>", dated_entries(tag, &entries, prefix));
            let expected: Vec<String> = ["new", "partial", "same-day", "undated", "unreadable"]
                .iter()
                .map(|name| format!("https://example.org/{name}{ext}"))
                .collect();
            assert_eq!(parse_sitemap(&content, url, None, false, since()), expected, "{namespace} {index}");
            assert_eq!(parse_sitemap(&content, url, None, false, None).len(), DATED.len(), "{namespace} {index}");
        }
    }
}

#[test]
fn test_parse_sitemap_since_applies_to_hreflang_links() {
    let entry = "<url><loc>https://example.org/en/a</loc>\
                 <xhtml:link rel=\"alternate\" hreflang=\"en\" href=\"https://example.org/en/a\"/>\
                 <xhtml:link rel=\"alternate\" hreflang=\"en-gb\" href=\"https://example.org/en-gb/a\"/>\
                 <xhtml:link rel=\"alternate\" hreflang=\"de\" href=\"https://example.org/de/a\"/>\
                 <xhtml:link rel=\"alternate\" hreflang=\"x-default\" href=\"https://example.org/a\"/>\
                 </url>";
    for (lastmod, target_lang, expected) in [
        ("2026-11-20", Some("de"), vec!["https://example.org/de/a"]),
        ("2026-11-20", None, vec!["https://example.org/en/a"]),
        ("2023-11-26", Some("de"), vec![]),
        ("2023-11-26", None, vec![]),
    ] {
        let dated = entry.replace("</url>", &format!("<lastmod>{lastmod}</lastmod></url>"));
        let content = format!(
            r#"<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">{dated}</urlset>"#
        );
        let found = parse_sitemap(&content, "https://example.org/sitemap.xml", target_lang, false, since());
        assert_eq!(found, expected, "{lastmod} {target_lang:?}");
    }
}

#[test]
fn test_parse_sitemap_since_keeps_txt_and_loose_locations() {
    let txt = "https://example.org/a\nhttps://example.org/b";
    assert_eq!(
        parse_sitemap(txt, "https://example.org/sitemap.txt", None, false, since()),
        ["https://example.org/a", "https://example.org/b"]
    );
    let loose = "<urlset><loc>https://example.org/loose</loc><lastmod>2020-01-01</lastmod></urlset>";
    assert_eq!(
        parse_sitemap(loose, "https://example.org/sitemap.xml", None, false, since()),
        ["https://example.org/loose"]
    );
}

#[test]
fn test_since_must_be_an_iso_date() {
    // the fork checks the date inside parse_sitemap and sitemap_search, before any request; here
    // the caller reads it with parse_since, which refuses it
    for since in ["01/11/2026", "2026-11", "", "yesterday"] {
        assert!(trafilatura::sitemaps::parse_since(since).is_err(), "{since}");
    }
    assert!(trafilatura::sitemaps::parse_since("2026-11-01").is_ok());
}

#[test]
fn test_sitemap_search_since() {
    let network = Network::canned();
    let base = "https://example.org";
    let index_or_set = |entries: &[(&str, Option<&str>)]| {
        let (root, tag) = if entries[0].0.ends_with(".xml") { ("sitemapindex", "sitemap") } else { ("urlset", "url") };
        let entries: Vec<(String, Option<&str>)> =
            entries.iter().map(|(location, lastmod)| (format!("{base}/{location}"), *lastmod)).collect();
        format!("<{root}>{}</{root}>", dated_entries(tag, &entries, ""))
    };
    type Map<'a> = Vec<(&'a str, Vec<(&'a str, Option<&'a str>)>)>;
    let cases: Vec<(&str, Map, Vec<&str>, Vec<&str>)> = vec![
        // old child sitemaps of an index are not downloaded
        (
            "",
            vec![
                ("sitemap.xml", vec![("part-a.xml", Some("2023-11-26")), ("part-b.xml", Some("2026-11-20"))]),
                ("part-b.xml", vec![("b", None)]),
            ],
            vec!["sitemap.xml", "part-b.xml"],
            vec!["b"],
        ),
        // a guessed sitemap with old entries only counts as found
        (
            "",
            vec![("sitemap.xml", vec![("a", Some("2023-11-26"))]), ("sitemap.xml.gz", vec![("b", None)])],
            vec!["sitemap.xml"],
            vec![],
        ),
        // old entries outside the subpage do not count, a later guess has a recent one inside
        (
            "/blog",
            vec![
                ("sitemap.xml", vec![("news/a", Some("2023-11-26"))]),
                ("sitemap.xml.gz", vec![("blog/b", Some("2026-11-20"))]),
            ],
            vec!["sitemap.xml", "sitemap.xml.gz"],
            vec!["blog/b"],
        ),
        // old entries inside the subpage do count
        (
            "/blog",
            vec![
                ("sitemap.xml", vec![("blog/a", Some("2023-11-26"))]),
                ("sitemap.xml.gz", vec![("blog/b", Some("2026-11-20"))]),
            ],
            vec!["sitemap.xml"],
            vec![],
        ),
    ];
    for (start, maps, fetched, expected) in cases {
        let map: Vec<(String, String)> =
            maps.iter().map(|(path, entries)| (format!("{base}/{path}"), index_or_set(entries))).collect();
        let (transport, requested) = Pages::new(map);
        network.replace(transport);
        let found = sitemap_search(
            &format!("{base}{start}"),
            None,
            false,
            Some(0.0),
            MAX_SITEMAPS_SEEN,
            &Config::default(),
            since(),
        );
        let expected: Vec<String> = expected.iter().map(|page| format!("{base}/{page}")).collect();
        assert_eq!(found, expected, "{start} {fetched:?}");
        let requests: Vec<String> =
            requested.lock().unwrap().iter().filter(|url| !url.ends_with("robots.txt")).cloned().collect();
        let fetched: Vec<String> = fetched.iter().map(|path| format!("{base}/{path}")).collect();
        assert_eq!(requests, fetched, "{start}");
    }
}

const URLSET: &str = r#"<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"><url><loc>https://example.org/a</loc></url></urlset>"#;
const RSS_FEED: &str = "<rss version=\"2.0\"><channel><title>Example</title><link>https://example.org/</link>\
    <item><title>Post</title><link>https://example.org/b</link>\
    <description>https://example.org/ignore</description></item></channel></rss>";
const ATOM_FEED: &str = "<feed xmlns=\"http://www.w3.org/2005/Atom\"><title>Example</title>\
    <link href=\"https://example.org/feed/atom\" rel=\"self\"/>\
    <entry><title>Post</title>\
    <link href=\"https://example.org/b\" rel=\"alternate\"/>\
    <link rel=\"replies\" href=\"https://example.org/b/comments\"/>\
    </entry></feed>";
const RDF_FEED: &str = "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns=\"http://purl.org/rss/1.0/\">\
    <channel rdf:about=\"https://example.org/feed.rdf\"><title>Example</title><link>https://example.org/</link>\
    <description>https://example.org/ignore</description>\
    <items><rdf:Seq><rdf:li rdf:resource=\"https://example.org/skip\"/></rdf:Seq></items></channel>\
    <item rdf:about=\"https://example.org/b\"><title>Post</title><link>https://example.org/b</link></item>\
    </rdf:RDF>";
const PREFIXES: [&str; 3] = ["\u{feff}", "<!-- generator -->", "\u{feff}<!-- generator -->"];

#[test]
fn test_leading_comment_before_sitemap() {
    // a comment or a BOM before the root element does not make an XML sitemap implausible
    let index = "<sitemapindex><sitemap><loc>https://example.org/part.xml</loc></sitemap></sitemapindex>";
    for prefix in PREFIXES {
        let url = "https://example.org/sitemap.xml";
        assert_eq!(parse_sitemap(&format!("{prefix}{URLSET}"), url, None, false, None), ["https://example.org/a"]);
        assert_eq!(
            parse_sitemap(&format!("{prefix}{index}"), url, None, false, None),
            ["https://example.org/part.xml"]
        );
    }
}

#[test]
fn test_feed_listed_as_sitemap() {
    // RSS, Atom and RDF documents listed as sitemaps yield their page links
    for body in [RSS_FEED, ATOM_FEED, RDF_FEED] {
        for prefix in PREFIXES {
            let found = parse_sitemap(&format!("{prefix}{body}"), "https://example.org/feed.xml", None, false, None);
            assert_eq!(found, ["https://example.org/b"], "{prefix:?} {body}");
        }
    }
}

#[test]
fn test_html_page_after_long_comment_is_not_a_sitemap() {
    // an HTML page stays rejected when a long comment hides the <html> tag from the first 150 characters
    let page = format!("<!-- {} --><html><body><a href='https://example.org/a'>x</a></body></html>", "x".repeat(200));
    assert!(parse_sitemap(&page, "https://example.org/sitemap", None, false, None).is_empty());
}

#[test]
fn test_robots_leading_bom() {
    // a leading BOM does not hide a Sitemap line
    for robots in [
        "\u{feff}Sitemap: https://example.org/s.xml",
        "\u{feff}sitemap: /s.xml",
        "\u{feff}Sitemap: https://example.org/s.xml # note\r\n",
    ] {
        assert_eq!(
            extract_robots_sitemaps(Some(robots), "https://example.org", &Config::default()),
            ["https://example.org/s.xml"],
            "{robots:?}"
        );
    }
}

#[test]
fn test_downloaded_sitemap_with_leading_comment() {
    // sitemap_search keeps a sitemap whose download starts with a comment
    let network = Network::canned();
    let url = "https://example.org/sitemap.xml";
    network.replace(Pages::new(pages(&[(url, format!("<!-- generator -->{URLSET}"))])).0);
    assert_eq!(search(url), ["https://example.org/a"]);
}

#[test]
fn test_robots_feed_is_read() {
    // a feed URL published in robots.txt is parsed as a feed, not as an empty sitemap
    let network = Network::canned();
    let feed_url = "https://example.org/feed/rss";
    for body in [RSS_FEED, ATOM_FEED, RDF_FEED] {
        let map = pages(&[
            ("https://example.org/robots.txt", format!("\u{feff}Sitemap: {feed_url}\n")),
            (feed_url, format!("<!-- generator -->{body}")),
        ]);
        network.replace(Pages::new(map).0);
        assert_eq!(search("https://example.org/"), ["https://example.org/b"], "{body}");
    }
}
