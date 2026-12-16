//! The fork's tests/downloads_tests.py: requests, retries, redirects, the SSRF guard, cookies,
//! decoding and URL queues.
//!
//! The fork's tests run local HTTP servers, as these do (`common::server`), and some go to the
//! network (httpbun.com), as these do. Python-only mechanics and what stands for them here:
//! - a mocked urllib3 pool (`MagicMock`): a local server answering the same way, or a transport
//!   giving the same responses (`set_transport` through `common::network`).
//! - the patched `urllib3.util.retry.time.sleep` and its recorded calls: `Network::with_nap`.
//! - `_send_urllib_request(url, no_ssl, config)`: `Network::send`; `_urllib3_is_live_page`:
//!   `Network::is_live`.
//! - the pool settings of `test_no_ssl_pool` and the proxy plumbing (`test_import_*_pysocks`,
//!   `test_proxy_plumbing`): unit tests of the agent in src/downloads/tests.rs.
//! - `Response.as_dict()` and `bool(response)`: the struct's fields.
//! - the log line the size check writes (`caplog`): the crate does not log.
//! - the brotli and zstd streams, made with Python's `brotli` and `compression.zstd` in the fork's
//!   test: the same streams in tests/data/compressed.
//! - the pycurl tests (`test_pycurl_*`, `use_pycurl=True`): there is no curl backend.
//! - the command-line part of `test_queue`: in cli_tests.rs, with the command line.

#![cfg(feature = "download")]

mod common;

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::network::{Answer, Network};
use common::server::{After, Server, respond};
use trafilatura::config::Config;
use trafilatura::decoding::{MAX_MEMBERS, decode_file, handle_compressed_file};
use trafilatura::downloads::{
    Network as Http, Response, SslRetry, Transport, USER_AGENT, add_to_compressed_dict, buffered_response_downloads,
    default_headers, determine_headers, fetch_response, fetch_url, is_global, is_live_page, is_suitable_response,
    load_download_buffer, parse_curl_headers,
};
use trafilatura::settings::Options;

const RESOURCES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/resources");

fn local_config() -> Config {
    let mut config = Config::default();
    config.set("SSRF_PROTECTION", "off");
    config
}

fn zero_options() -> Options {
    let mut config = Config::default();
    config.set("MIN_OUTPUT_SIZE", "0");
    config.set("MIN_EXTRACTED_SIZE", "0");
    Options::with_config(config)
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn compressed(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/compressed/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// The waits a network makes, recorded.
fn napping() -> (Http, Arc<Mutex<Vec<f64>>>) {
    let naps = Arc::new(Mutex::new(Vec::new()));
    let recorded = naps.clone();
    (Http::with_nap(move |seconds| recorded.lock().unwrap().push(seconds)), naps)
}

fn send(url: &str, no_ssl: bool, config: &Config) -> Option<Response> {
    Http::new().send(url, no_ssl, config).ok().flatten()
}

#[test]
fn test_urllib_request_releases_conn_on_oversize() {
    // a body past MAX_FILE_SIZE: the download stops and the connection is let go
    let closed = Arc::new(AtomicBool::new(false));
    let seen = closed.clone();
    let server = Server::start(move |_, stream| {
        let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", 1u64 << 30).as_bytes());
        let chunk = vec![b'x'; 1 << 17];
        while stream.write_all(&chunk).is_ok() {}
        seen.store(true, Ordering::SeqCst);
        After::Close
    });
    assert!(send(&format!("{}/", server.base), false, &local_config()).is_none());
    let started = Instant::now();
    while !closed.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(closed.load(Ordering::SeqCst));
}

#[test]
fn test_urllib_request_recovers_after_oversize() {
    let release = Arc::new(AtomicBool::new(false));
    let released = release.clone();
    let server = Server::start(move |request, stream| {
        if request.path == "/oversize" {
            let _ =
                stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", (1 << 17) + 1).as_bytes());
            let _ = stream.write_all(&vec![b'x'; 1 << 17]);
            let _ = stream.flush();
            // the socket stays open with an unread tail until the next request is done
            let started = Instant::now();
            while !released.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(10));
            }
            return After::Close;
        }
        respond(stream, request, 200, &[], b"ok")
    });
    let mut config = local_config();
    config.set("MAX_FILE_SIZE", "1024");
    config.set("DOWNLOAD_TIMEOUT", "1");
    // a retry on a fresh connection would hide the fault
    config.set("MAX_REDIRECTS", "0");
    assert!(send(&format!("{}/oversize", server.base), false, &config).is_none());
    let response = send(&format!("{}/ok", server.base), false, &config).unwrap();
    release.store(true, Ordering::SeqCst);
    assert_eq!(response.data, b"ok");
    let peers: Vec<u16> = server.requests.lock().unwrap().iter().map(|request| request.peer_port).collect();
    assert_eq!(peers.len(), 2);
    assert_ne!(peers[0], peers[1]);
}

#[test]
fn test_urllib_request_resolves_relative_url() {
    // the URL of the response is absolute: the request's, or the redirect's resolved
    let other =
        Server::start(|request, stream| respond(stream, request, 200, &[], b"<html><body><p>ABC</p></body></html>"));
    let elsewhere = format!("{}/elsewhere", other.base);
    let target = elsewhere.clone();
    let server = Server::start(move |request, stream| match request.path.as_str() {
        "/old" => respond(stream, request, 302, &[("Location", "/section/")], b""),
        "/away" => respond(stream, request, 302, &[("Location", &target)], b""),
        _ => respond(stream, request, 200, &[], b"<html><body><p>ABC</p></body></html>"),
    });
    let base = &server.base;
    for (path, expected) in
        [("/news/news", format!("{base}/news/news")), ("/old", format!("{base}/section/")), ("/away", elsewhere)]
    {
        let response = send(&format!("{base}{path}"), false, &local_config()).unwrap();
        assert_eq!(response.url, expected, "{path}");
    }
}

#[test]
fn test_urllib_request_resolves_redirect_against_last_hop() {
    let hits = Arc::new(Mutex::new(Vec::<String>::new()));
    let other_base = Arc::new(Mutex::new(String::new()));
    let handler = |hits: Arc<Mutex<Vec<String>>>, other: Arc<Mutex<String>>| {
        move |request: &common::server::Request, stream: &mut TcpStream| {
            hits.lock().unwrap().push(request.path.clone());
            let other = other.lock().unwrap().clone();
            let redirects: HashMap<&str, String> = HashMap::from([
                ("/cross", format!("{other}/hop")),
                ("/hop", "/final".to_owned()),
                ("/cross-relative", format!("{other}/sub/hop")),
                ("/sub/hop", "final".to_owned()),
                ("/retried", format!("{other}/flaky")),
            ]);
            if let Some(location) = redirects.get(request.path.as_str()) {
                return respond(stream, request, 302, &[("Location", location)], b"");
            }
            if request.path == "/flaky" && hits.lock().unwrap().iter().filter(|path| *path == "/flaky").count() == 1 {
                return respond(stream, request, 503, &[("Retry-After", "0")], b"");
            }
            respond(stream, request, 200, &[], b"")
        }
    };
    let first = Server::start(handler(hits.clone(), other_base.clone()));
    let second = Server::start(handler(hits.clone(), other_base.clone()));
    *other_base.lock().unwrap() = second.base.clone();
    for (path, expected) in [("/cross", "/final"), ("/cross-relative", "/sub/final"), ("/retried", "/flaky")] {
        hits.lock().unwrap().clear();
        let (network, _) = napping();
        let response = network.send(&format!("{}{path}", first.base), false, &local_config()).unwrap().unwrap();
        assert_eq!(response.status, 200, "{path}");
        assert_eq!(response.url, format!("{}{expected}", second.base), "{path}");
    }
}

#[test]
fn test_response_object() {
    let my_html = b"<html><body><p>ABC</p></body></html>";
    let mut response = Response::new(my_html.to_vec(), 200, "https://example.org");
    response.store_headers([("X-Header".to_owned(), "xyz".to_owned())]);
    assert_eq!(response.header("x-header"), Some("xyz"));
    assert!(response.headers.as_ref().unwrap().iter().any(|(name, _)| name == "x-header"));
    response.decode_data(true, None);
    assert_eq!(response.html.as_deref(), Some(std::str::from_utf8(my_html).unwrap()));
    // data, status, url
    let options = Options::default();
    let mut response = Response::new(Vec::new(), 200, "https://httpbin.org/encoding/utf8");
    for size in [10_000_000, 1] {
        response.data = b"ABC".repeat(size);
        assert!(!is_suitable_response(&response.url.clone(), &response, &options));
    }
    response.data = std::fs::read(format!("{RESOURCES}/utf8.html")).unwrap();
    assert!(is_suitable_response(&response.url.clone(), &response, &options));
    let text = decode_file(&response.data, None);
    let mut dom = trafilatura::tree::Dom::new();
    assert!(trafilatura::parse::load_html(&mut dom, &text).is_some());
    // the stray <http:> tag in the file used to discard the whole document
    let options = Options { url: Some(response.url.clone()), ..zero_options() };
    assert!(
        trafilatura::extract(&response.data, &options, &[], None)
            .unwrap()
            .contains("UTF-8 encoded sample plain-text file")
    );
}

#[test]
fn test_is_live_page() {
    let network = Network::canned();
    network.replace(Http::new());
    let config = Config::default();
    assert!(Http::new().is_live("https://httpbun.com/status/301", &config));
    assert!(!Http::new().is_live("https://httpbun.com/status/404", &config));
    assert!(!is_live_page("https://httpbun.com/status/403", &config));
}

#[test]
fn test_fetch() {
    let network = Network::canned();
    network.replace(Http::new());
    let config = Config::default();
    // sanity check
    assert!(send("", true, &config).is_none());
    assert!(fetch_url("#@1234", false, &config, None).is_none());
    assert!(fetch_url("https://httpbun.com/status/404", false, &config, None).is_none());
    // no SSL, no decoding
    let url = "https://httpbun.com/status/200";
    for no_ssl in [true, false] {
        let response = send(url, no_ssl, &config).unwrap();
        let body = String::from_utf8_lossy(&response.data);
        assert!(body.contains("200") && body.contains("OK"), "{body}");
        assert!(response.header("x-powered-by").unwrap().starts_with("httpbun"));
    }
    // redirects followed
    assert!(fetch_url("https://httpbun.com/redirect/2", false, &config, None).unwrap().len() > 100);
    // no redirect allowed: nothing fetched
    let mut new_config = Config::default();
    new_config.set("MAX_REDIRECTS", "0");
    assert!(fetch_url("https://httpbun.com/redirect/1", false, &new_config, None).is_none());
    // timeout
    new_config.set("DOWNLOAD_TIMEOUT", "1");
    assert!(send("https://httpbun.com/delay/2", true, &new_config).is_none());
    // MAX_FILE_SIZE
    let mut size_config = Config::default();
    size_config.set("MAX_FILE_SIZE", "1");
    assert!(send("https://httpbun.com/html", true, &size_config).is_none());
}

#[test]
fn test_ssrf_protection() {
    let network = Network::canned();
    network.replace(Http::new());
    // loopback, private, link-local, IPv4-mapped and NAT64 private addresses are not public
    for (address, global) in [
        ("127.0.0.1", false),
        ("::ffff:10.0.0.1", false),
        ("::1", false),
        ("10.0.0.1", false),
        ("93.184.216.34", true),
        ("64:ff9b::a00:1", false),
        ("64:ff9b::7f00:1", false),
        ("64:ff9b::5db8:d822", true),
    ] {
        assert_eq!(is_global(address.parse().unwrap()), global, "{address}");
    }
    let server =
        Server::start(|request, stream| respond(stream, request, 200, &[], b"<html><body><p>local</p></body></html>"));
    let url = format!("{}/", server.base);
    let default = Config::default();
    let open = local_config();
    // blocked by default
    assert!(send(&url, false, &default).is_none());
    // the opt-out holds in the same process, the setting is not kept
    assert_eq!(send(&url, false, &open).unwrap().status, 200);
    assert!(send(&url, false, &default).is_none());
    assert!(!Http::new().is_live(&url, &default));
    assert!(Http::new().is_live(&url, &open));
    assert!(!is_live_page(&url, &default));
    assert!(is_live_page(&url, &open));
}

#[test]
fn test_urllib3_live_page_retries() {
    let server = Server::start(|request, stream| {
        let path = request.path.as_str();
        if let Some(step) = path.strip_prefix("/chain/").filter(|step| *step != "0") {
            let next = format!("/chain/{}", step.parse::<u32>().unwrap() - 1);
            return respond(stream, request, 301, &[("Location", &next)], b"");
        }
        respond(stream, request, 200, &[], b"")
    });
    // a site of its own for the flaky and stalled paths, counted apart
    let count = Arc::new(AtomicUsize::new(0));
    let statuses = Server::start(move |request, stream| {
        let first = request.path == "/flaky" && count.fetch_add(1, Ordering::SeqCst) == 0;
        if first || request.path == "/stall" {
            return respond(stream, request, 503, &[("Retry-After", "86400")], b"");
        }
        respond(stream, request, 200, &[], b"")
    });
    let config = local_config();
    let (network, naps) = napping();
    assert!(network.is_live(&format!("{}/chain/2", server.base), &config));
    assert!(network.is_live(&format!("{}/chain/3", server.base), &config));
    assert!(network.is_live(&format!("{}/flaky", statuses.base), &config));
    assert_eq!(*naps.lock().unwrap(), [trafilatura::downloads::MAX_BACKOFF]);
    naps.lock().unwrap().clear();
    assert!(!network.is_live(&format!("{}/stall", statuses.base), &config));
    assert_eq!(*naps.lock().unwrap(), [trafilatura::downloads::MAX_BACKOFF; 2]);
}

#[test]
fn test_urllib3_read_errors_retried_once() {
    let network = Network::canned();
    let body = format!("<html><body>{}</body></html>", "x".repeat(100));
    let page = body.clone();
    let drops = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
    let server = Server::start(move |request, stream| {
        let key = format!("{} {}", request.method, request.path);
        let seen = {
            let mut drops = drops.lock().unwrap();
            let count = drops.entry(key).or_insert(0);
            *count += 1;
            *count
        };
        if request.path == "/drop" && seen == 1 {
            // closed without an answer, as a server does with a stale keep-alive connection
            return After::Close;
        }
        if request.path == "/slow" {
            // longer than DOWNLOAD_TIMEOUT
            std::thread::sleep(Duration::from_secs(2));
        }
        respond(stream, request, 200, &[], page.as_bytes());
        After::Close
    });
    let mut config = local_config();
    config.set("DOWNLOAD_TIMEOUT", "1");
    let (http, naps) = napping();
    network.replace(http.clone());
    assert_eq!(fetch_url(&format!("{}/drop", server.base), false, &config, None).as_deref(), Some(body.as_str()));
    assert!(fetch_url(&format!("{}/slow", server.base), false, &config, None).is_none());
    assert_eq!(server.hits("GET", "/drop"), 2);
    assert_eq!(server.hits("GET", "/slow"), 2);
    assert!(http.is_live(&format!("{}/drop", server.base), &config));
    assert!(!http.is_live(&format!("{}/slow", server.base), &config));
    assert_eq!(server.hits("HEAD", "/drop"), 2);
    assert_eq!(server.hits("HEAD", "/slow"), 2);
    assert!(naps.lock().unwrap().is_empty());
}

/// A transport failing the TLS handshake a number of times, then answering; the attempts counted.
struct SslFailures {
    failures: usize,
    calls: AtomicUsize,
}

impl Transport for SslFailures {
    fn send(&self, url: &str, _no_ssl: bool, _config: &Config) -> Result<Option<Response>, SslRetry> {
        if self.calls.fetch_add(1, Ordering::SeqCst) < self.failures {
            return Err(SslRetry("bad cert".to_owned()));
        }
        Ok(Some(Response::new(b"<html>ok</html>".to_vec(), 200, url)))
    }

    fn is_live(&self, _url: &str, _config: &Config) -> bool {
        true
    }
}

#[test]
fn test_urllib_request_ssl_retry() {
    let _network = Network::canned();
    let attempt = |failures: usize, config: &Config| {
        let transport = Arc::new(SslFailures { failures, calls: AtomicUsize::new(0) });
        trafilatura::downloads::set_transport(transport.clone());
        let found = fetch_response("https://ssl.example/", false, false, config).is_some();
        (found, transport.calls.load(Ordering::SeqCst))
    };
    // the first request fails, the retry without verification works
    assert_eq!(attempt(1, &Config::default()), (true, 2));
    // both fail: exactly one retry
    assert_eq!(attempt(usize::MAX, &Config::default()), (false, 2));
    // fallback off: no retry without verification
    let mut config = Config::default();
    config.set("INSECURE_SSL_FALLBACK", "off");
    assert_eq!(attempt(1, &config), (false, 1));
}

#[test]
fn test_urllib_request_chunked_gzip() {
    let network = Network::canned();
    network.replace(Http::new());
    for (id, payload, max_size, accepted) in [
        ("html", format!("<html><body>{}</body></html>", "x".repeat(1000)).into_bytes(), "20000000", true),
        // compressed under the cap, decompressed over it
        ("over-cap", vec![b'0'; 100_000], "10000", false),
    ] {
        let body = gzip(&payload);
        let server = Server::start(move |_, stream| {
            let mut sent = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
            for chunk in body.chunks(100) {
                sent.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                sent.extend_from_slice(chunk);
                sent.extend_from_slice(b"\r\n");
            }
            sent.extend_from_slice(b"0\r\n\r\n");
            let _ = stream.write_all(&sent);
            After::Close
        });
        let mut config = local_config();
        config.set("MAX_FILE_SIZE", max_size);
        let response = fetch_response(&format!("{}/", server.base), false, false, &config);
        if accepted {
            assert_eq!(response.unwrap().data, payload, "{id}");
        } else {
            assert!(response.is_none(), "{id}");
        }
    }
}

#[test]
fn test_urllib_request_cert_error_not_retried() {
    // a TLS handshake that fails: the insecure fallback or nothing, no retry and no backoff
    let network = Network::canned();
    for (fallback, attempts) in [("on", 2), ("off", 1)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let counted = connections.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                counted.fetch_add(1, Ordering::SeqCst);
                let mut hello = [0u8; 512];
                let _ = stream.read(&mut hello);
                let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\nnot a TLS server");
            }
        });
        let (http, naps) = napping();
        network.replace(http);
        let mut config = local_config();
        config.set("INSECURE_SSL_FALLBACK", fallback);
        assert!(fetch_url(&format!("https://127.0.0.1:{port}/"), false, &config, None).is_none());
        assert_eq!(connections.load(Ordering::SeqCst), attempts, "{fallback}");
        assert!(naps.lock().unwrap().is_empty());
    }
}

#[test]
fn test_fetch_response_decode_cap() {
    // the request's MAX_FILE_SIZE reaches the decompression
    let network = Network::canned();
    let body = gzip(&vec![b'0'; 25_000_000]);
    network.replace(Answer(move |url: &str| Some(Response::new(body.clone(), 200, url))));
    let mut raised = Config::default();
    raised.set("MAX_FILE_SIZE", "30000000");
    assert!(fetch_response("https://example.org/", true, false, &raised).unwrap().html.unwrap().starts_with("000"));
    // the default cap: decompression refused, the raw bytes kept
    assert!(
        !fetch_response("https://example.org/", true, false, &Config::default())
            .unwrap()
            .html
            .unwrap()
            .starts_with("000")
    );
}

#[test]
fn test_extract_decode_cap() {
    let body = format!("<p>{}</p>", "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ".repeat(5));
    let gz = gzip(format!("<html><body><article>{body}</article></body></html>").as_bytes());
    assert!(trafilatura::extract(&gz, &Options::default(), &[], None).unwrap().contains("Lorem ipsum"));
    let mut lowered = Config::default();
    lowered.set("MAX_FILE_SIZE", "100");
    assert!(trafilatura::extract(&gz, &Options::with_config(lowered), &[], None).is_none());
}

#[test]
fn test_config() {
    // default accept-encoding
    let headers = default_headers();
    let accepted: HashSet<&str> =
        headers.iter().find(|(name, _)| name == "accept-encoding").unwrap().1.split(',').collect();
    assert!(["deflate", "gzip", "br", "zstd"].iter().all(|coding| accepted.contains(coding)));
    // default user agent
    let default = determine_headers(&Config::default(), None);
    let header = |headers: &[(String, String)], name: &str| {
        headers.iter().find(|(known, _)| known == name).map(|(_, value)| value.clone())
    };
    assert_eq!(header(&default, "User-Agent").as_deref(), Some(USER_AGENT));
    assert!(header(&default, "Cookie").is_none());
    // user agents rotation
    let custom = determine_headers(&Config::from_file(format!("{RESOURCES}/newsettings.cfg")).unwrap(), None);
    assert!(["Chrome", "Firefox"].contains(&header(&custom, "User-Agent").unwrap().as_str()));
    assert_eq!(header(&custom, "Cookie").as_deref(), Some("yummy_cookie=choco; tasty_cookie=strawberry"));
}

#[test]
fn test_partial_config_headers() {
    let mut partial = Config::empty();
    partial.set("USER_AGENTS", "Firefox");
    let mut expected = default_headers();
    expected.iter_mut().find(|(name, _)| name == "User-Agent").unwrap().1 = "Firefox".to_owned();
    assert_eq!(determine_headers(&partial, None), expected);
    // nothing set: the default headers
    assert_eq!(determine_headers(&Config::empty(), None), default_headers());
}

fn scratch_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("trafilatura-rs-tests-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn test_cookie_file() {
    let network = Network::canned();
    network.replace(Http::new());
    let cases: [(Option<&[&str]>, &str, &str, &str); 7] = [
        // only the cookies matching the domain and the path are sent
        (
            Some(&["127.0.0.1\tFALSE\t/\tFALSE\t0\tsession\tabc", ".example.org\tTRUE\t/\tFALSE\t0\tother\tno"]),
            "/page",
            "",
            "session=abc",
        ),
        (Some(&["127.0.0.1\tFALSE\t/private\tFALSE\t0\tsession\tabc"]), "/page", "", ""),
        (Some(&["127.0.0.1\tFALSE\t/private\tFALSE\t0\tsession\tabc"]), "/private/page", "", "session=abc"),
        // expired cookies and secure cookies over HTTP are left out
        (Some(&["127.0.0.1\tFALSE\t/\tFALSE\t1\tsession\tabc"]), "/page", "", ""),
        (Some(&["127.0.0.1\tFALSE\t/\tTRUE\t0\tsession\tabc"]), "/page", "", ""),
        // the cookie file comes before COOKIE
        (Some(&["127.0.0.1\tFALSE\t/\tFALSE\t0\tsession\tabc"]), "/page", "lang=en", "session=abc"),
        // a missing cookie file sends no cookie
        (None, "/page", "lang=en", ""),
    ];
    let server = Server::start(|request, stream| {
        let body = format!("received cookies: {}", request.header("cookie").unwrap_or(""));
        respond(stream, request, 200, &[], body.as_bytes())
    });
    for (number, (lines, path, cookie, expected)) in cases.into_iter().enumerate() {
        let dir = scratch_dir(&format!("cookies-{number}"));
        let cookiefile = dir.join("cookies.txt");
        let _ = std::fs::remove_file(&cookiefile);
        if let Some(lines) = lines {
            std::fs::write(&cookiefile, format!("# Netscape HTTP Cookie File\n{}\n", lines.join("\n"))).unwrap();
        }
        let mut config = local_config();
        config.set("COOKIE", cookie);
        config.set("COOKIE_FILE", cookiefile.to_str().unwrap());
        let result = fetch_url(&format!("{}{path}", server.base), false, &config, None);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(result.as_deref(), Some(format!("received cookies: {expected}").as_str()), "case {number}");
    }
}

#[test]
fn test_cookie_file_malformed_url() {
    let network = Network::canned();
    network.replace(Http::new());
    let dir = scratch_dir("cookies-malformed");
    let cookiefile = dir.join("cookies.txt");
    std::fs::write(&cookiefile, "# Netscape HTTP Cookie File\n").unwrap();
    let mut config = Config::default();
    config.set("COOKIE_FILE", cookiefile.to_str().unwrap());
    let result = fetch_url("http://[::1/page", false, &config, None);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(result.is_none());
}

#[test]
fn test_parse_curl_headers() {
    let raw = b"HTTP/1.1 301 Moved Permanently\r\nLocation: /final\r\n\r\nHTTP/2 200\r\nContent-Type: text/html; charset=utf-8\r\nX-Colon: a:b:c\r\njunk line without separator\r\n\r\n";
    let expected: HashMap<String, String> = HashMap::from([
        ("Content-Type".to_owned(), "text/html; charset=utf-8".to_owned()),
        ("X-Colon".to_owned(), "a:b:c".to_owned()),
    ]);
    assert_eq!(parse_curl_headers(raw), expected);
    assert!(parse_curl_headers(b"").is_empty());
}

#[test]
fn test_decode() {
    let html_string = "<html><head/><body><div>ABC</div></body></html>";
    assert_eq!(decode_file(b" ", None), " ");
    for (name, stream) in [
        ("gzip", gzip(html_string.as_bytes())),
        ("zlib", zlib(html_string.as_bytes())),
        ("brotli", compressed("html.br")),
        ("zstd", compressed("html.zst")),
        // servers compressing on the fly write frames without a declared content size
        ("zstd stream", compressed("html-stream.zst")),
    ] {
        assert_eq!(handle_compressed_file(&stream, None), html_string.as_bytes(), "{name}");
        assert_eq!(decode_file(&stream, None), html_string, "{name}");
    }
    // errors
    let bad_files: Vec<Vec<u8>> = vec![
        "äöüß".as_bytes().to_vec(),
        b"\x1f\x8b\x08abc".to_vec(),
        b"\x28\xb5\x2f\xfdabc".to_vec(),
        // a truncated frame decompresses to a prefix, not the whole document
        compressed("truncated-stream.zst"),
        // a reserved bit set in the frame header descriptor
        compressed("reserved-bit.zst"),
    ];
    for bad_file in &bad_files {
        assert_eq!(&handle_compressed_file(bad_file, None), bad_file);
    }
    // multi-member gzip streams are joined (pigz, bgzip)
    let multi = [gzip(b"<html>part1 "), gzip(b"part2</html>")].concat();
    assert_eq!(handle_compressed_file(&multi, None), b"<html>part1 part2</html>");
    // a stream expanding past MAX_FILE_SIZE is left as it is
    let bomb = gzip(&vec![b'0'; 25_000_000]);
    assert_eq!(handle_compressed_file(&bomb, None), bomb);
    // a raised cap holds
    assert_eq!(handle_compressed_file(&bomb, Some(30_000_000)), vec![b'0'; 25_000_000]);
    // too many members
    let member = gzip(b"a");
    let flood = member.repeat(MAX_MEMBERS + 1);
    assert_eq!(handle_compressed_file(&flood, None), flood);
    assert_eq!(handle_compressed_file(&member.repeat(MAX_MEMBERS), None), vec![b'a'; MAX_MEMBERS]);
    let padded = [gzip(b"<html>a "), vec![0; 8], gzip(b"b</html>"), vec![0; 8]].concat();
    assert_eq!(handle_compressed_file(&padded, None), b"<html>a b</html>");
    // zstd
    assert_eq!(handle_compressed_file(&compressed("multi-frame.zst"), None), b"<html>a b</html>");
    let truncated = compressed("short.zst");
    assert_eq!(handle_compressed_file(&truncated, None), truncated);
    let zstd_bomb = compressed("bomb.zst");
    assert_eq!(handle_compressed_file(&zstd_bomb, None), zstd_bomb);
    // brotli
    let brotli_bomb = compressed("bomb.br");
    assert_eq!(handle_compressed_file(&brotli_bomb, None), brotli_bomb);
    assert_eq!(handle_compressed_file(&compressed("small.br"), None), b"<html>a</html>");
}

#[test]
fn test_queue() {
    let _network = Network::canned();
    // conversion and storage
    add_to_compressed_dict(&["ftps://www.example.org/".to_owned(), "http://".to_owned()], None, None, None, false);
    // blacklist and URL filter
    let blacklist: HashSet<String> = ["example.org/skip".to_owned()].into();
    let store = add_to_compressed_dict(
        &["https://example.org/page".to_owned(), "https://example.org/skip".to_owned()],
        Some(&blacklist),
        Some(&["/page".to_owned()]),
        None,
        false,
    );
    assert_eq!(store.dump_urls(), ["https://example.org/page"]);
    // blacklist entries are compared without protocol and trailing slashes
    let urls: Vec<String> =
        ["https://example.org/a", "https://example.org/b", "http://example.org/c"].map(str::to_owned).to_vec();
    let blacklist: HashSet<String> = ["https://example.org/a/".to_owned(), "example.org/c".to_owned()].into();
    assert_eq!(
        add_to_compressed_dict(&urls, Some(&blacklist), None, None, false).dump_urls(),
        ["https://example.org/b"]
    );
    // response download buffer: empty input, no network
    assert!(buffered_response_downloads(&[], 1, None).is_empty());
    // download buffer
    let inputurls: Vec<String> = (1..7).flat_map(|i| (1..4).map(move |j| format!("https://test{i}.org/{j}"))).collect();
    let store = add_to_compressed_dict(&inputurls, None, None, None, false);
    assert_eq!(load_download_buffer(&store, 5.0).len(), 6);
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(load_download_buffer(&store, 0.1).len(), 6);
}
