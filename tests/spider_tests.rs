//! The fork's tests/spider_tests.py: redirects, meta refresh, link processing and the focused
//! crawler.
//!
//! The network is the fork's canned one (`common::network`); a test that patches `fetch_response`,
//! `fetch_url` or `get_rules` gives a transport with the same answers (robots.txt absent for a
//! patched `get_rules` returning None). Python-only mechanics and what stands for them here:
//! - `spider.URL_STORE = UrlStore(...)` and `patch.object(spider, "URL_STORE", ...)`:
//!   `replace_url_store`.
//! - the patched `sleep` and its recorded calls: the waits the network logs.
//! - `patch.object(spider, "probe_alternative_homepage", return_value=(None, None, None))`: a start
//!   page that cannot be downloaded.
//! - the patched `CrawlParameters.is_valid_link` of `test_process_links_fragment_navigation`, which
//!   checks that links are checked without their fragment: the links stored, which are.
//! - `parse_robots` given None, a number or bytes: no Rust string is one.
//! - `test_process_links` checks, after its "invalid links" and "not crawlable" steps, lists it
//!   took before them: here the store is checked, with what the fork's store holds then.

#![cfg(feature = "download")]

mod common;

use std::collections::{HashMap, HashSet};

use common::network::{Answer, Event, Network};
use trafilatura::config::Config;
use trafilatura::courlan::UrlStore;
use trafilatura::downloads::Response;
use trafilatura::spider::{
    CrawlOptions, CrawlParameters, crawl_page, focused_crawler, get_rules, init_crawl, is_same_site,
    is_still_navigation, is_target_language, parse_robots, probe_alternative_homepage, process_links, process_response,
    refresh_detection, replace_url_store, url_store,
};

fn fresh_store() {
    replace_url_store(UrlStore::default());
}

fn params(start: &str) -> CrawlParameters {
    CrawlParameters::new(start, &CrawlOptions::default()).unwrap()
}

fn with_lang(start: &str, lang: &str) -> CrawlParameters {
    CrawlParameters::new(start, &CrawlOptions { lang: Some(lang.to_owned()), ..CrawlOptions::default() }).unwrap()
}

fn with_rules(start: &str, robots: &str) -> CrawlParameters {
    CrawlParameters::new(start, &CrawlOptions { rules: Some(parse_robots("", robots)), ..CrawlOptions::default() })
        .unwrap()
}

fn page(body: &str, status: u16, url: &str) -> Option<Response> {
    Some(Response::new(body.as_bytes().to_vec(), status, url))
}

fn strings(urls: &[&str]) -> Vec<String> {
    urls.iter().map(|url| (*url).to_owned()).collect()
}

fn is_robots(url: &str) -> bool {
    url.ends_with("/robots.txt")
}

#[test]
fn test_redirections() {
    let _network = Network::canned();
    let config = Config::default();
    assert!(probe_alternative_homepage("xyz", &config, None, 0.0).is_none());
    let (_, _, base) =
        probe_alternative_homepage("https://httpbun.com/redirect-to?url=https://example.org", &config, None, 0.0)
            .unwrap();
    assert_eq!(base, "https://example.org");
    // a meta refresh to a target that cannot be reached: a failed redirect
    assert!(probe_alternative_homepage("https://example.com/refresh-home", &config, None, 0.0).is_none());
}

#[test]
fn test_meta_redirections() {
    let _network = Network::canned();
    let tests: [(&str, &str, Option<&str>); 9] = [
        // empty
        ("\"refresh\"", "https://httpbun.com/", Some("https://httpbun.com/")),
        ("<html></html>", "https://httpbun.com/", Some("https://httpbun.com/")),
        // unusable
        ("<html>REDIRECT!</html>", "https://httpbun.com/", Some("https://httpbun.com/")),
        // malformed
        (
            "<html><meta http-equiv=\"refresh\" content=\"3600\n&lt;meta http-equiv=\" content-type=\"\"></html>",
            "https://httpbun.com/",
            Some("https://httpbun.com/"),
        ),
        // wrong URL
        ("<html><meta http-equiv=\"refresh\" content=\"0; url=1234\"/></html>", "https://httpbun.com/", None),
        // normal
        (
            "<html><meta http-equiv=\"refresh\" content=\"0; url=https://httpbun.com/html\"/></html>",
            "http://test.org/",
            Some("https://httpbun.com/html"),
        ),
        // no "url=" prefix
        (
            "<html><meta http-equiv=\"refresh\" content=\"0; https://httpbun.com/html\"/></html>",
            "http://test.org/",
            Some("https://httpbun.com/html"),
        ),
        // relative URLs, from the page
        (
            "<html><meta http-equiv=\"refresh\" content=\"0; url=/html\"/></html>",
            "https://httpbun.com/status/404",
            Some("https://httpbun.com/html"),
        ),
        (
            "<html><meta http-equiv=\"refresh\" content=\"0; url=200\"/></html>",
            "https://httpbun.com/status/404",
            Some("https://httpbun.com/status/200"),
        ),
    ];
    for (htmlstring, homepage, expected) in tests {
        let found = refresh_detection(htmlstring, homepage, &Config::default(), None, 0.0);
        assert_eq!(found.as_ref().map(|(_, url)| url.as_str()), expected, "{htmlstring}");
        if let (Some((html, _)), Some(expected)) = (found, expected) {
            assert_eq!(html == htmlstring, expected == homepage, "{htmlstring}");
        }
    }
}

#[test]
fn test_meta_refresh_content_parsing() {
    let network = Network::canned();
    network.replace(Answer(|url: &str| page("<html></html>", 200, url)));
    for (id, case) in common::cases("spider_tests", "test_meta_refresh_content_parsing") {
        let (htmlstring, homepage, expected) = (
            common::string(&case["htmlstring"]),
            common::string(&case["homepage"]),
            common::string(&case["expected_homepage"]),
        );
        let (html, url) = refresh_detection(&htmlstring, &homepage, &Config::default(), None, 0.0).unwrap();
        assert_eq!(url, expected, "{id}");
        assert_eq!(html == htmlstring, expected == homepage, "{id}");
    }
}

#[test]
fn test_meta_refresh_on_start_page() {
    let network = Network::canned();
    for (id, case) in common::cases("spider_tests", "test_meta_refresh_on_start_page") {
        let refresh = common::string(&case["refresh"]);
        let expected_log: Vec<String> = serde_json::from_value(case["expected_log"].clone()).unwrap();
        let expected_todo: Vec<String> = serde_json::from_value(case["expected_todo"].clone()).unwrap();
        fresh_store();
        network.replace(Answer(move |url: &str| {
            let body = if url.contains("robots") {
                "User-agent: *\nDisallow: /private/".to_owned()
            } else {
                format!("<meta http-equiv=\"refresh\" content=\"{refresh}\"><a href=\"/a\">a</a>")
            };
            page(&body, 200, if url.ends_with("/go") { "https://other.org/x" } else { url })
        }));
        network.log();
        let options = CrawlOptions { max_seen_urls: 1, ..CrawlOptions::default() };
        let (todo, _) = focused_crawler("https://example.org", &options).unwrap();
        let log: Vec<String> = network
            .log()
            .into_iter()
            .map(|event| match event {
                Event::Get(url) => url[19..].to_owned(),
                Event::Wait(_) => "wait".to_owned(),
            })
            .collect();
        assert_eq!((log, todo), (expected_log, expected_todo), "{id}");
    }
}

#[test]
fn test_process_links() {
    let _network = Network::canned();
    fresh_store();
    let base_url = "https://example.org";
    let store = url_store;
    let crawl = params(base_url);
    let htmlstring = r#"<html><body><a href="https://example.org/page1"/><a href="https://example.org/page1/"/><a href="https://test.org/page1"/></body></html>"#;
    // 1 internal link in total
    process_links(htmlstring, &crawl, None);
    assert_eq!(store().find_known_urls(base_url).len(), 1);
    assert_eq!(store().find_unvisited_urls(base_url).len(), 1);
    // same with content already seen
    process_links(htmlstring, &crawl, None);
    assert_eq!(store().find_unvisited_urls(base_url).len(), 1);
    assert_eq!(store().find_known_urls(base_url).len(), 1);
    // navigation links
    let (url1, url2) = ("https://example.org/tag/number1", "https://example.org/page2");
    process_links(&format!(r#"<html><body><a href="{url1}"/><a href="{url2}"/></body></html>"#), &crawl, None);
    let todo = store().find_unvisited_urls(base_url);
    assert_eq!(store().find_known_urls(base_url).len(), 3);
    assert_eq!(todo.len(), 3);
    assert_eq!(todo[0], url1);
    // malformed relative link
    process_links(r#"<html><body><a href="//[::1"/></body></html>"#, &crawl, None);
    assert_eq!(store().find_known_urls(base_url).len(), 3);
    // cleaning and language
    let (url, target) = ("https://example.org/en/page1/?", "https://example.org/en/page1/");
    process_links(
        &format!(r#"<html><body><p>This is an English page.</p><a href="{url}"/></body></html>"#),
        &with_lang(base_url, "en"),
        None,
    );
    let todo = store().find_unvisited_urls(base_url);
    assert_eq!(store().find_known_urls(base_url).len(), 4);
    assert_eq!(todo.len(), 4);
    assert!(todo.iter().any(|link| link == target));
    // URLs out of scope
    let url = "https://example.org/section2/page2";
    process_links(
        &format!(r#"<html><body><a href="{url}"/></body></html>"#),
        &params("https://example.org/section1/"),
        None,
    );
    assert!(!store().find_unvisited_urls(base_url).iter().any(|link| link == url));
    assert_eq!(store().find_known_urls(base_url).len(), 4);
    // wrong language
    let url = "https://example.org/en/page2";
    process_links(&format!(r#"<html><body><a href="{url}"/></body></html>"#), &with_lang(base_url, "de"), None);
    assert!(!store().find_unvisited_urls(base_url).iter().any(|link| link == url));
    assert_eq!(store().find_known_urls(base_url).len(), 4);
    // invalid links: the fork's test checks the lists it took before; the store gets the home
    // page from "#anchor" (as in the fork), nothing from the other links
    let crawl = params(base_url);
    process_links(
        r##"<html><body><a href="#anchor"/><a href="mailto:user@example.org"/><a href="tel:1234567890"/></body></html>"##,
        &crawl,
        None,
    );
    let stored = strings(&[
        "https://example.org/tag/number1",
        "https://example.org/page1",
        "https://example.org/page2",
        "https://example.org/en/page1/",
        "https://example.org/",
    ]);
    assert_eq!(store().find_known_urls(base_url), stored);
    // not crawlable
    process_links(r#"<html><body><a href="https://example.org/login"/></body></html>"#, &crawl, None);
    assert_eq!(store().find_known_urls(base_url), stored);
    assert_eq!(store().find_unvisited_urls(base_url), stored);
    // queue evaluation
    let mut todo: Vec<String> = Vec::new();
    assert!(!is_still_navigation(&todo));
    todo.push("https://example.org/en/page1".to_owned());
    assert!(!is_still_navigation(&todo));
    todo.push("https://example.org/tag/1".to_owned());
    assert!(is_still_navigation(&todo));
}

#[test]
fn test_process_links_fragments() {
    let network = Network::canned();
    network.answer_all(None);
    let base = "https://example.org";
    let paths = ["/page", "/page#comments", "/page#top", "/page?item=1#top", "/page?item=2#top", "/page?item=%23top"];
    let html: String = paths.iter().map(|path| format!(r#"<a href="{path}">link</a>"#)).collect();
    fresh_store();
    let crawl = params(base);
    let expected: HashSet<String> = ["/page", "/page?item=1", "/page?item=2", "/page?item=%23top"]
        .iter()
        .map(|path| format!("{base}{path}"))
        .collect();
    process_links(&html, &crawl, Some(base));
    assert_eq!(url_store().find_unvisited_urls(base).into_iter().collect::<HashSet<_>>(), expected);
    process_links(&html, &crawl, Some(base));
    let unvisited = url_store().find_unvisited_urls(base);
    assert_eq!(unvisited.len(), expected.len());
    assert_eq!(unvisited.into_iter().collect::<HashSet<_>>(), expected);
    let store = UrlStore::default();
    store.add_urls(&[format!("{base}/page")], &[], true);
    replace_url_store(store);
    process_links(&html, &crawl, Some(base));
    let mut rest = expected;
    rest.remove(&format!("{base}/page"));
    assert_eq!(url_store().find_unvisited_urls(base).into_iter().collect::<HashSet<_>>(), rest);
}

#[test]
fn test_process_links_fragment_navigation() {
    let network = Network::canned();
    network.answer_all(None);
    let base = "https://example.org";
    let store = UrlStore::default();
    store.add_urls(&[format!("{base}/")], &[], true);
    replace_url_store(store);
    let crawl = params(base);
    process_links(
        r##"<a href="/page">page</a><a href="/tag/topic#top">nav</a><a href="#local">local</a>"##,
        &crawl,
        Some(base),
    );
    assert_eq!(url_store().find_unvisited_urls(base), [format!("{base}/tag/topic"), format!("{base}/page")]);
}

#[test]
fn test_crawl_page_failed_start() {
    let network = Network::canned();
    network.answer_all(None);
    fresh_store();
    let mut crawl = params("https://example.org");
    url_store().add_urls(std::slice::from_ref(&crawl.start), &[], false);
    crawl_page(&mut crawl, true);
    assert_eq!(crawl.i, 0);
}

#[test]
fn test_crawl_logic() {
    let _network = Network::canned();
    let url = "https://httpbun.com/html";
    fresh_store();
    // erroneous webpage
    assert!(CrawlParameters::new("xyz", &CrawlOptions::default()).is_err());
    assert!(url_store().get_known_domains().is_empty());
    // empty request
    let crawl = params("https://example.org");
    process_response(None, &crawl);
    assert!(url_store().get_known_domains().is_empty());
    assert!(crawl.start == crawl.base && crawl.base == crawl.reference && crawl.reference == "https://example.org");
    assert_eq!((crawl.i, crawl.known_num, crawl.is_on), (0, 0, true));
    assert!(crawl.lang.is_none());
    assert!(crawl.rules.is_none());
    // already visited
    let crawl = init_crawl(url, &CrawlOptions { known_links: strings(&[url]), ..CrawlOptions::default() }).unwrap();
    assert_eq!(crawl.base, "https://httpbun.com");
    assert_eq!((crawl.i, crawl.known_num, crawl.is_on), (0, 1, false));
    assert!(url_store().find_unvisited_urls(&crawl.base).is_empty());
    assert_eq!(url_store().find_known_urls(&crawl.base), ["https://httpbun.com/html"]);
    // normal webpage
    fresh_store();
    let crawl = init_crawl(url, &CrawlOptions::default()).unwrap();
    assert!(url_store().find_unvisited_urls(&crawl.base).is_empty());
    assert_eq!(url_store().find_known_urls(&crawl.base), [url]);
    assert_eq!(crawl.base, "https://httpbun.com");
    assert_eq!(crawl.i, 1);
    assert!(!crawl.is_on);
    // delay between requests
    assert_eq!(url_store().get_crawl_delay("https://httpbun.com", 5.0), 5.0);
    assert_eq!(url_store().get_crawl_delay("https://httpbun.com", 2.0), 2.0);
    // existing todo
    let crawl =
        init_crawl(url, &CrawlOptions { todo: strings(&[url, "http://irrelevant.com"]), ..CrawlOptions::default() })
            .unwrap();
    assert!(url_store().find_unvisited_urls(&crawl.base).is_empty());
    assert_eq!(crawl.base, "https://httpbun.com");
    assert_eq!(crawl.i, 0);
    assert!(!crawl.is_on);
    // new todo
    let crawl =
        init_crawl(url, &CrawlOptions { todo: strings(&["https://httpbun.com/links/1/1"]), ..CrawlOptions::default() })
            .unwrap();
    assert_eq!(crawl.base, "https://httpbun.com");
    assert_eq!(url_store().find_unvisited_urls(&crawl.base), ["https://httpbun.com/links/1/1"]);
    assert_eq!(crawl.i, 0);
    assert!(crawl.is_on);
    assert_eq!(crawl.known_num, 2);
}

#[test]
fn test_crawl_directory_scope() {
    let network = Network::canned();
    let inside = "https://example.org/blog/article";
    let outside = "https://example.org/blogger/article";
    let html = format!(
        r#"<html><body><a href="article">relative</a><a href="{outside}">sibling</a><a href="/search?next=https://example.org/blog/article">query</a><a href="/outside#https://example.org/blog/article">fragment</a></body></html>"#
    );
    for (id, case) in common::cases("spider_tests", "test_crawl_directory_scope") {
        let start = common::string(&case["start"]);
        fresh_store();
        let body = html.clone();
        network.replace(Answer(move |url: &str| if is_robots(url) { None } else { page(&body, 200, url) }));
        network.log();
        let (todo, known) =
            focused_crawler(&start, &CrawlOptions { max_seen_urls: 5, ..CrawlOptions::default() }).unwrap();
        let requested: Vec<String> = network.requests().into_iter().filter(|url| !is_robots(url)).collect();
        assert_eq!(requested[1..], [inside], "{id}");
        assert!(todo.is_empty(), "{id}");
        assert!(!known.iter().any(|url| url == outside), "{id}");
    }
}

#[test]
fn test_crawl_resumed_directory_scope() {
    let network = Network::canned();
    network.answer_all(None);
    let crawl = params("https://example.org/blog/");
    for (id, case) in common::cases("spider_tests", "test_crawl_resumed_directory_scope") {
        let link = common::string(&case["link"]);
        let expected = case["expected"].as_bool().unwrap();
        assert_eq!(
            crawl.filter_list(std::slice::from_ref(&link)),
            if expected { vec![link.clone()] } else { vec![] },
            "{id}"
        );
        assert_eq!(crawl.is_valid_link(&link), expected, "{id}");
    }
}

#[test]
fn test_crawl_resumed_with_known_links() {
    let _network = Network::canned();
    fresh_store();
    let todo = strings(&["https://example.org/a", "https://example.org/b"]);
    let known = strings(&["https://example.org/", "https://example.org/a", "https://example.org/b"]);
    let options = CrawlOptions {
        todo: todo.clone(),
        known_links: known.clone(),
        rules: Some(parse_robots("", "")),
        ..CrawlOptions::default()
    };
    let crawl = init_crawl("https://example.org", &options).unwrap();
    assert_eq!(url_store().find_unvisited_urls(&crawl.base), todo);
    assert_eq!(url_store().find_known_urls(&crawl.base), known);
}

#[test]
fn test_resume_after_same_site_redirect() {
    let network = Network::canned();
    network.answer_all(None);
    for (id, case) in common::cases("spider_tests", "test_resume_after_same_site_redirect") {
        let start = common::string(&case["start"]);
        let todo: Vec<String> = serde_json::from_value(case["todo"].clone()).unwrap();
        fresh_store();
        let options = CrawlOptions {
            max_seen_urls: 0,
            todo: todo.clone(),
            rules: Some(parse_robots("", "")),
            ..CrawlOptions::default()
        };
        let (resumed, _) = focused_crawler(&start, &options).unwrap();
        assert_eq!(resumed, todo, "{id}");
    }
}

#[test]
fn test_resume_after_cross_site_redirect() {
    let network = Network::canned();
    network.answer_all(None);
    fresh_store();
    let options = CrawlOptions {
        max_seen_urls: 0,
        todo: strings(&["https://other.org/a"]),
        rules: Some(parse_robots("", "")),
        ..CrawlOptions::default()
    };
    let (resumed, _) = focused_crawler("http://example.org", &options).unwrap();
    assert!(resumed.is_empty());
}

#[test]
fn test_crawl_page() {
    let _network = Network::canned();
    let base_url = "https://httpbun.com";
    let links = || strings(&["https://httpbun.com/links/2/2"]);
    fresh_store();
    url_store().add_urls(&links(), &[], false);
    let mut crawl = params(base_url);
    crawl_page(&mut crawl, false);
    let mut todo = url_store().find_unvisited_urls(base_url);
    todo.sort();
    assert_eq!(todo, ["https://httpbun.com/links/2/0", "https://httpbun.com/links/2/1"]);
    assert_eq!((crawl.i, crawl.is_on, crawl.known_num), (1, true, 3));
    // prune path, and the same with the start page
    for initial in [false, true] {
        fresh_store();
        url_store().add_urls(&links(), &[], false);
        let mut crawl =
            CrawlParameters::new(base_url, &CrawlOptions { prune_xpath: strings(&["//a"]), ..CrawlOptions::default() })
                .unwrap();
        crawl_page(&mut crawl, initial);
        assert!(url_store().find_unvisited_urls(base_url).is_empty(), "{initial}");
        assert_eq!(crawl.i, 1, "{initial}");
    }
    // start page
    fresh_store();
    url_store().add_urls(&strings(&["https://httpbun.com/html"]), &[], false);
    let mut crawl = with_lang(base_url, "de");
    crawl_page(&mut crawl, true);
    assert!(url_store().find_unvisited_urls(base_url).is_empty());
    assert_eq!(url_store().find_known_urls(base_url).len(), 1);
    assert_eq!(crawl.i, 1);
}

#[test]
fn test_is_target_language() {
    let htmlstring = format!("<html><body><p>{}</p></body></html>", "Hier ist ein Text auf Deutsch. ".repeat(20));
    if trafilatura::utils::LANGID {
        assert!(is_target_language(&htmlstring, Some("de")));
        assert!(!is_target_language(&htmlstring, Some("en")));
        assert!(is_target_language(&htmlstring, Some("zz")));
    } else {
        assert!(is_target_language(&htmlstring, Some("en")));
    }
}

#[test]
fn test_error_pages() {
    let network = Network::canned();
    fresh_store();
    let base_url = "https://error-pages.org";
    let html = r#"<html><body><a href="/from-error">x</a></body></html>"#;
    let crawl = params(base_url);
    for status in [404, 500] {
        process_response(page(html, status, &format!("{base_url}/missing")).as_ref(), &crawl);
    }
    // the URL of the error page is recorded, its links are not queued
    assert_eq!(url_store().find_known_urls(base_url), [format!("{base_url}/missing")]);
    assert!(url_store().find_unvisited_urls(base_url).is_empty());
    process_response(page(html, 200, &format!("{base_url}/found")).as_ref(), &crawl);
    assert_eq!(url_store().find_unvisited_urls(base_url), [format!("{base_url}/from-error")]);
    // a homepage with an error status cannot be reached
    let homepage = format!("{base_url}/");
    let target = homepage.clone();
    network.replace(Answer(move |_: &str| page(html, 404, &target)));
    assert!(probe_alternative_homepage(&homepage, &Config::default(), None, 0.0).is_none());
    let target = homepage.clone();
    network.replace(Answer(move |_: &str| page(html, 200, &target)));
    assert_eq!(probe_alternative_homepage(&homepage, &Config::default(), None, 0.0).unwrap().2, base_url);
}

#[test]
fn test_scheme_upgrade() {
    let network = Network::canned();
    fresh_store();
    let links: String = (0..3).map(|i| format!(r#"<a href="https://scheme-upgrade.org/p{i}.html">x</a>"#)).collect();
    let html = format!("<html><body>{links}</body></html>");
    network.replace(Answer(
        move |url: &str| if is_robots(url) { None } else { page(&html, 200, &url.replace("http://", "https://")) },
    ));
    let (_, mut known) = focused_crawler("http://scheme-upgrade.org", &CrawlOptions::default()).unwrap();
    known.sort();
    assert_eq!(
        known,
        [
            "https://scheme-upgrade.org/",
            "https://scheme-upgrade.org/p0.html",
            "https://scheme-upgrade.org/p1.html",
            "https://scheme-upgrade.org/p2.html"
        ]
    );
}

#[test]
fn test_host_redirect() {
    let network = Network::canned();
    fresh_store();
    let html = r#"<html><body><a href="/p1.html">x</a><a href="https://other-host.org/p2.html">y</a></body></html>"#;
    network.replace(Answer(
        move |url: &str| if is_robots(url) { None } else { page(html, 200, "https://other-host.org/") },
    ));
    let crawl = init_crawl("http://host-redirect.org", &CrawlOptions::default()).unwrap();
    assert_eq!(crawl.base, "http://host-redirect.org");
    assert!(url_store().find_unvisited_urls(&crawl.base).is_empty());
}

#[test]
fn test_response_redirect_links() {
    let _network = Network::canned();
    for (id, case) in common::cases("spider_tests", "test_response_redirect_links") {
        let (start, final_url) = (common::string(&case["start"]), common::string(&case["final_url"]));
        let should_queue = case["should_queue"].as_bool().unwrap();
        fresh_store();
        let crawl = with_rules(&start, "");
        process_response(page(r#"<a href="/about">About</a>"#, 200, &final_url).as_ref(), &crawl);
        let expected = if should_queue { vec![format!("{start}/about")] } else { vec![] };
        assert_eq!(url_store().find_unvisited_urls(&crawl.base), expected, "{id}");
        assert!(url_store().dump_urls().contains(&final_url), "{id}");
        assert!(!url_store().unvisited_urls_text().lines().any(|url| url == final_url), "{id}");
    }
}

#[test]
fn test_is_same_site() {
    assert!(is_same_site("http://Example.org:8080", "https://www.example.org:8080"));
    assert!(!is_same_site("https://example.org", "https://www2.example.org"));
    assert!(!is_same_site("https://example.org", "https://www.example.org:8443"));
    assert!(!is_same_site("https://example.org", "http://example.org"));
}

#[test]
fn test_blacklist_full_urls() {
    let network = Network::canned();
    network.answer_all(None);
    let options =
        CrawlOptions { blacklist: strings(&["https://example.org/a/", "example.org/b"]), ..CrawlOptions::default() };
    let crawl = CrawlParameters::new("https://example.org/", &options).unwrap();
    assert!(!crawl.is_valid_link("https://example.org/a"));
    assert!(!crawl.is_valid_link("http://example.org/b/"));
    assert!(crawl.is_valid_link("https://example.org/c"));
}

#[test]
fn test_robots_rules_naming_trafilatura() {
    assert!(
        !with_rules("https://example.org", "User-agent: trafilatura\nDisallow: /")
            .is_valid_link("https://example.org/page")
    );
    assert!(!with_rules("https://example.org", "User-agent: *\nDisallow: /").is_valid_link("https://example.org/page"));
    assert!(
        with_rules("https://example.org", "User-agent: googlebot\nDisallow: /")
            .is_valid_link("https://example.org/page")
    );
    let crawl = with_rules("https://example.org", "User-agent: trafilatura\nDisallow: /private");
    assert!(!crawl.is_valid_link("https://example.org/private"));
    assert!(crawl.is_valid_link("https://example.org/public"));
}

#[test]
fn test_www_redirect() {
    let network = Network::canned();
    for (start, homepage) in [
        ("https://twin-redirect.org", "https://www.twin-redirect.org/"),
        ("https://www.twin-redirect.org", "https://twin-redirect.org/"),
        ("http://twin-redirect.org", "https://www.twin-redirect.org/"),
        ("http://www.twin-redirect.org", "https://twin-redirect.org/"),
    ] {
        fresh_store();
        let base = homepage.trim_end_matches('/');
        let html = format!(r#"<html><body><a href="{base}/p1.html">x</a><a href="/p2.html">y</a></body></html>"#);
        network.replace(Answer(move |url: &str| if is_robots(url) { None } else { page(&html, 200, homepage) }));
        let crawl = init_crawl(start, &CrawlOptions::default()).unwrap();
        assert!(crawl.base == base && crawl.reference == base, "{start}");
        let todo = url_store().find_unvisited_urls(&crawl.base);
        assert!(todo.contains(&format!("{base}/p1.html")), "{start}");
        assert!(todo.contains(&format!("{base}/p2.html")), "{start}");
    }
    // the crawl stays in the directory of the start URL
    fresh_store();
    let html = r#"<html><body><a href="https://www.twin-redirect.org/blog/p1.html">x</a><a href="https://www.twin-redirect.org/about">y</a></body></html>"#;
    network.replace(Answer(
        move |url: &str| if is_robots(url) { None } else { page(html, 200, "https://www.twin-redirect.org/blog/") },
    ));
    let crawl = init_crawl("https://twin-redirect.org/blog/", &CrawlOptions::default()).unwrap();
    assert_eq!(crawl.base, "https://www.twin-redirect.org");
    assert_eq!(crawl.reference, "https://www.twin-redirect.org/blog");
    let todo = url_store().find_unvisited_urls(&crawl.base);
    assert!(todo.iter().any(|url| url == "https://www.twin-redirect.org/blog/p1.html"));
    assert!(!todo.iter().any(|url| url == "https://www.twin-redirect.org/about"));
}

#[test]
fn test_www_redirect_keeps_rules_and_homepage() {
    let network = Network::canned();
    fresh_store();
    let homepage = "https://www.twin-rules.org/";
    let html = format!(r#"<html><body><a href="{homepage}p1.html">x</a></body></html>"#);
    network.replace(Answer(move |url: &str| {
        if is_robots(url) { page("User-agent: *\nCrawl-delay: 7", 200, url) } else { page(&html, 200, homepage) }
    }));
    let crawl = init_crawl("https://twin-rules.org", &CrawlOptions::default()).unwrap();
    assert_eq!(crawl.base, "https://www.twin-rules.org");
    assert_eq!(url_store().get_crawl_delay(&crawl.base, 5.0), 7.0);
    assert!(!url_store().find_unvisited_urls(&crawl.base).iter().any(|url| url == homepage));
}

#[test]
fn test_focused_crawler() {
    let _network = Network::canned();
    fresh_store();
    let (_, known) =
        focused_crawler("https://httpbun.com/links/2/2", &CrawlOptions { max_seen_urls: 2, ..CrawlOptions::default() })
            .unwrap();
    assert!(!known.is_empty());
}

#[test]
fn test_robots() {
    let _network = Network::canned();
    assert!(get_rules("1234", &Config::default()).is_none());
    let robots_url = "https://example.org/robots.txt";
    let rules = parse_robots(robots_url, "Allow: *");
    assert!(rules.can_fetch("*", "https://example.org/1"));
    let rules = parse_robots(robots_url, "User-agent: *\nDisallow: /");
    assert!(!rules.can_fetch("*", "https://example.org/1"));
    let rules = parse_robots(robots_url, "User-agent: *\nDisallow: /private");
    assert!(!rules.can_fetch("*", "https://example.org/private"));
    assert!(rules.can_fetch("*", "https://example.org/public"));
    let rules = parse_robots(robots_url, "Allow: *\nUser-agent: *\nCrawl-delay: 10");
    assert_eq!(rules.crawl_delay("*"), Some(10));
}

/// Requested URL: final URL after HTTP redirects and the page's content.
fn redirect_site() -> HashMap<&'static str, (&'static str, &'static str)> {
    HashMap::from([
        ("https://example.org/", ("https://example.org/", r#"<a href="/a">a</a><a href="/b">b</a>"#)),
        ("https://example.org/a", ("https://example.org/private/a", r#"<a href="/from-a">a</a>"#)),
        ("https://example.org/b", ("https://example.org/public/b", r#"<a href="/from-b">b</a>"#)),
        ("https://example.org/start", ("https://example.org/private/start", r#"<a href="/from-start">s</a>"#)),
        (
            "https://example.org/refresh",
            (
                "https://example.org/refresh",
                r#"<meta http-equiv="refresh" content="0; url=/r"><a href="/from-refresh-page">p</a>"#,
            ),
        ),
        ("https://example.org/r", ("https://example.org/private/r", r#"<a href="/from-r">r</a>"#)),
    ])
}

#[test]
fn test_robots_after_http_redirect() {
    let network = Network::canned();
    let site = redirect_site();
    network.replace(Answer(move |url: &str| {
        let (last, content) = site.get(url).copied().unwrap_or((url, ""));
        page(&format!("<html><body>{content}</body></html>"), 200, last)
    }));
    for (id, case) in common::cases("spider_tests", "test_robots_after_http_redirect") {
        let start = common::string(&case["start"]);
        let expected: Vec<String> = serde_json::from_value(case["expected"].clone()).unwrap();
        url_store().reset();
        let options = CrawlOptions {
            rules: Some(parse_robots("", "User-agent: *\nDisallow: /private/")),
            ..CrawlOptions::default()
        };
        let (_, known) = focused_crawler(&start, &options).unwrap();
        let mut found: Vec<String> = known.into_iter().filter(|url| url.contains("/from-")).collect();
        found.sort();
        assert_eq!(found, expected, "{id}");
    }
}

#[test]
fn test_focused_crawler_politeness() {
    let network = Network::canned();
    for (id, case) in common::cases("spider_tests", "test_focused_crawler_politeness") {
        let robots = common::string(&case["robots"]);
        let todo: Option<Vec<String>> = serde_json::from_value(case["todo"].clone()).unwrap();
        let expected: Vec<String> = serde_json::from_value(case["expected"].clone()).unwrap();
        fresh_store();
        network.replace(Answer(move |url: &str| {
            if url.ends_with("robots.txt") {
                page(&robots, 200, url)
            } else {
                page(r#"<html><body><a href="/a">a</a></body></html>"#, 200, url)
            }
        }));
        network.log();
        let options = CrawlOptions { max_seen_urls: 2, todo: todo.unwrap_or_default(), ..CrawlOptions::default() };
        focused_crawler("https://example.org", &options).unwrap();
        let log = network.log();
        let requests: Vec<String> = log
            .iter()
            .filter_map(|event| match event {
                Event::Get(url) => Some(
                    url.strip_prefix("https://example.org").filter(|path| !path.is_empty()).unwrap_or("/").to_owned(),
                ),
                Event::Wait(_) => None,
            })
            .collect();
        assert_eq!(requests, expected, "{id}");
        let pattern: String = log.iter().map(|event| if matches!(event, Event::Wait(_)) { 's' } else { 'r' }).collect();
        assert!(!pattern.contains("rr"), "{id}: {pattern}");
    }
}

/// Crawl parameters with the rules and the settings' user agents and wait.
fn with_agents(robots: &str, user_agents: &str, sleep_time: &str) -> CrawlParameters {
    let mut config = Config::default();
    config.set("USER_AGENTS", user_agents);
    config.set("SLEEP_TIME", sleep_time);
    let options = CrawlOptions {
        rules: Some(parse_robots("https://example.org/robots.txt", robots)),
        config,
        ..CrawlOptions::default()
    };
    CrawlParameters::new("https://example.org", &options).unwrap()
}

#[test]
fn test_robots_custom_user_agents() {
    // robots.txt checks apply all configured USER_AGENTS (#1204)
    let network = Network::canned();
    for (user_agents, robots, expected) in [
        ("mybot/1.0", "User-agent: mybot\nDisallow: /", false),
        ("mybot/1.0", "User-agent: trafilatura\nDisallow: /", true),
        ("goodbot/1.0\nmybot/1.0", "User-agent: mybot\nDisallow: /", false),
    ] {
        let mut params = with_agents(robots, user_agents, "5");
        let url = "https://example.org/page";
        assert_eq!(params.is_valid_link(url), expected, "{user_agents:?} {robots:?}");
        assert_eq!(
            trafilatura::spider::is_disallowed_by_robots(
                params.rules.as_ref(),
                "https://example.org",
                url,
                &params.config
            ),
            !expected
        );
        let store = UrlStore::default();
        store.add_urls(&[url.to_owned()], &[], false);
        replace_url_store(store);
        network.answer_all(None);
        network.log();
        crawl_page(&mut params, false);
        let fetched = network.requests().iter().any(|request| request == url);
        assert_eq!(fetched, expected, "{user_agents:?} {robots:?}");
    }
}

#[test]
fn test_get_crawl_delay_custom_user_agents() {
    // the longest Crawl-delay across the configured USER_AGENTS, else SLEEP_TIME (#1204)
    let get_crawl_delay = trafilatura::spider::get_crawl_delay;
    let agents = "mybot/1.0\notherbot/1.0";
    let rules = "User-agent: mybot\nCrawl-delay: 3\nUser-agent: *\nCrawl-delay: 1";
    assert_eq!(get_crawl_delay(&with_agents(rules, agents, "5")), 3.0);
    assert_eq!(get_crawl_delay(&with_agents("User-agent: *\nCrawl-delay: 1", agents, "5")), 1.0);
    assert_eq!(get_crawl_delay(&with_agents("User-agent: *\nCrawl-delay: 0", agents, "5")), 0.0);
    assert_eq!(get_crawl_delay(&with_agents("User-agent: *\nDisallow: /private", agents, "5")), 5.0);
}
