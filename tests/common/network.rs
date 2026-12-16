//! The network as the fork's tests see it (its conftest `mock_network` fixture): canned responses
//! by URL, a redirect given as the final URL, and `is_live` for the known URLs. Tests that put
//! another transport in place hold `Network`, so that they do not run side by side.
//!
//! The fork's suite takes the politeness waits out (`no_politeness_delay`): here the waits are
//! not made but logged, in order with the requests (`Network::log`).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use trafilatura::config::Config;
use trafilatura::downloads::{Response, SslRetry, Transport, set_transport};

const RESOURCES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/resources");

fn resource(name: &str) -> Vec<u8> {
    std::fs::read(format!("{RESOURCES}/{name}")).expect("a resource")
}

/// URL to the body and the final URL.
pub fn canned_responses() -> HashMap<String, (Vec<u8>, String)> {
    let mut canned: Vec<(&str, Vec<u8>, Option<&str>)> = vec![
        ("https://example.org/", resource("httpbin_sample.html"), None),
        ("https://httpbun.com/html", resource("httpbin_sample.html"), None),
        ("https://httpbun.com/status/200", b"<html><body><p>status 200 ok</p></body></html>".to_vec(), None),
        (
            "https://httpbun.com/links/2/2",
            br#"<html><head><title>Links</title></head><body><a href="/links/2/0">0</a> <a href="/links/2/1">1</a> 2</body></html>"#.to_vec(),
            None,
        ),
        (
            "https://www.w3.org/blog/feed/",
            br#"<?xml version="1.0" encoding="utf-8"?><feed xmlns="http://www.w3.org/2005/Atom"><title>W3C Blog</title><entry><link href="https://www.w3.org/blog/2024/a-post/"/></entry></feed>"#.to_vec(),
            None,
        ),
        (
            "https://httpbun.com/redirect-to?url=https://example.org",
            b"<html><body>redirected</body></html>".to_vec(),
            Some("https://example.org"),
        ),
        ("https://www.sitemaps.org/robots.txt", b"Sitemap: https://www.sitemaps.org/sitemap.xml".to_vec(), None),
        ("https://www.sitemaps.org/sitemap.xml", resource("sitemap.xml"), None),
        ("https://sitemaps.org/sitemap.xml", resource("sitemap.xml"), None),
        (
            "https://example.com/blog",
            br#"<html><head><title>Blog</title><link rel="alternate" type="application/rss+xml" href="https://example.com/feed.xml"/></head><body><p>posts</p></body></html>"#.to_vec(),
            None,
        ),
        (
            "https://example.com/feed.xml",
            br#"<?xml version="1.0" encoding="utf-8"?><feed xmlns="http://www.w3.org/2005/Atom"><title>Blog feed</title><entry><link href="https://example.com/blog/post-1"/></entry></feed>"#.to_vec(),
            None,
        ),
        (
            "https://multi.example.com/",
            br#"<html><head><title>Multi</title><link rel="alternate" type="application/rss+xml" href="https://multi.example.com/feed1.xml"/><link rel="alternate" type="application/atom+xml" href="https://multi.example.com/feed2.xml"/></head><body><p>posts</p></body></html>"#.to_vec(),
            None,
        ),
        (
            "https://multi.example.com/feed1.xml",
            br#"<?xml version="1.0" encoding="utf-8"?><feed xmlns="http://www.w3.org/2005/Atom"><title>First feed</title><entry><link href="https://multi.example.com/post-1"/></entry></feed>"#.to_vec(),
            None,
        ),
        (
            "https://multi.example.com/feed2.xml",
            br#"<?xml version="1.0" encoding="utf-8"?><feed xmlns="http://www.w3.org/2005/Atom"><title>Second feed</title><entry><link href="https://multi.example.com/post-2"/></entry></feed>"#.to_vec(),
            None,
        ),
        (
            "https://example.com/plain",
            b"<html><head><title>Plain</title></head><body><p>nothing</p></body></html>".to_vec(),
            None,
        ),
        (
            "https://news.google.com/rss/search?q=site:handelsblatt.com&hl=de&scoring=n&num=100",
            br#"<?xml version="1.0" encoding="utf-8"?><feed xmlns="http://www.w3.org/2005/Atom"><title>News</title><entry><link href="https://www.handelsblatt.com/article-1"/></entry></feed>"#.to_vec(),
            None,
        ),
        (
            "https://example.com/refresh-home",
            br#"<html><head><meta http-equiv="refresh" content="0; url=https://example.com/missing"/></head><body><p>redirecting</p></body></html>"#.to_vec(),
            None,
        ),
    ];
    canned.drain(..).map(|(url, body, last)| (url.to_owned(), (body, last.unwrap_or(url).to_owned()))).collect()
}

/// A request or a wait, in the order made.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Get(String),
    Wait(f64),
}

static LOG: LazyLock<Mutex<Vec<Event>>> = LazyLock::new(|| Mutex::new(Vec::new()));

fn record(event: Event) {
    LOG.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(event);
}

/// The canned network.
pub struct Canned(pub HashMap<String, (Vec<u8>, String)>);

impl Transport for Canned {
    fn send(&self, url: &str, _no_ssl: bool, _config: &Config) -> Result<Option<Response>, SslRetry> {
        record(Event::Get(url.to_owned()));
        Ok(self.0.get(url).map(|(body, last)| Response::new(body.clone(), 200, last)))
    }

    fn head(&self, url: &str, _no_ssl: bool, _config: &Config) -> Result<Option<Response>, SslRetry> {
        // a HEAD request: no body, 200 for a live page, else 404
        Ok(Some(Response::new(
            Vec::new(),
            if self.0.keys().any(|known| known.starts_with(url.trim_end_matches('/'))) { 200 } else { 404 },
            url,
        )))
    }

    fn pause(&self, seconds: f64) {
        record(Event::Wait(seconds));
    }
}

/// A transport answering every URL with what a function gives (the fork's `patch(..., return_value=...)`).
pub struct Answer<F: Fn(&str) -> Option<Response> + Send + Sync>(pub F);

impl<F: Fn(&str) -> Option<Response> + Send + Sync> Transport for Answer<F> {
    fn send(&self, url: &str, _no_ssl: bool, _config: &Config) -> Result<Option<Response>, SslRetry> {
        record(Event::Get(url.to_owned()));
        Ok((self.0)(url))
    }

    fn head(&self, url: &str, _no_ssl: bool, _config: &Config) -> Result<Option<Response>, SslRetry> {
        // a HEAD request: no body, 200 for a live page, else 404
        Ok(Some(Response::new(Vec::new(), if (self.0)(url).is_some() { 200 } else { 404 }, url)))
    }

    fn pause(&self, seconds: f64) {
        record(Event::Wait(seconds));
    }
}

static HELD: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// The network held by one test: the canned one unless replaced, put back when the test ends.
pub struct Network {
    _guard: MutexGuard<'static, ()>,
}

impl Network {
    /// The canned network, for this test alone.
    pub fn canned() -> Network {
        let guard = HELD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        set_transport(Arc::new(Canned(canned_responses())));
        LOG.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clear();
        Network { _guard: guard }
    }

    /// The requests and waits made since the last call (or since the test began).
    pub fn log(&self) -> Vec<Event> {
        std::mem::take(&mut *LOG.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    /// The waits made since the last call to `log` or `waits`.
    pub fn waits(&self) -> Vec<f64> {
        self.log()
            .into_iter()
            .filter_map(|event| if let Event::Wait(seconds) = event { Some(seconds) } else { None })
            .collect()
    }

    /// The URLs requested since the last call to `log` or `requests`.
    pub fn requests(&self) -> Vec<String> {
        self.log().into_iter().filter_map(|event| if let Event::Get(url) = event { Some(url) } else { None }).collect()
    }

    /// Another transport for the rest of the test.
    pub fn replace(&self, transport: impl Transport + 'static) {
        set_transport(Arc::new(transport));
    }

    /// `replace` with a transport the test keeps a handle on.
    pub fn replace_arc(&self, transport: Arc<dyn Transport>) {
        set_transport(transport);
    }

    /// A transport giving every URL the same text (`patch(fetch_url, return_value=text)`).
    pub fn answer_all(&self, text: Option<&str>) {
        let text = text.map(str::to_owned);
        self.replace(Answer(move |url: &str| {
            text.as_ref().map(|text| Response::new(text.clone().into_bytes(), 200, url))
        }));
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        set_transport(Arc::new(Canned(canned_responses())));
    }
}

/// Pages by URL, every host live; the URLs requested recorded.
pub struct Pages {
    pub pages: HashMap<String, Vec<u8>>,
    pub requested: Arc<Mutex<Vec<String>>>,
}

impl Pages {
    pub fn new(pages: impl IntoIterator<Item = (String, String)>) -> (Pages, Arc<Mutex<Vec<String>>>) {
        let requested = Arc::new(Mutex::new(Vec::new()));
        let pages = pages.into_iter().map(|(url, body)| (url, body.into_bytes())).collect();
        (Pages { pages, requested: requested.clone() }, requested)
    }
}

impl Transport for Pages {
    fn send(&self, url: &str, _no_ssl: bool, _config: &Config) -> Result<Option<Response>, SslRetry> {
        record(Event::Get(url.to_owned()));
        self.requested.lock().unwrap().push(url.to_owned());
        Ok(self.pages.get(url).map(|body| Response::new(body.clone(), 200, url)))
    }

    fn head(&self, url: &str, _no_ssl: bool, _config: &Config) -> Result<Option<Response>, SslRetry> {
        // a HEAD request: no body, 200 for a live page, else 404
        Ok(Some(Response::new(Vec::new(), if true { 200 } else { 404 }, url)))
    }

    fn pause(&self, seconds: f64) {
        record(Event::Wait(seconds));
    }
}
