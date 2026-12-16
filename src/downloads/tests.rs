use super::*;

#[test]
fn curl_headers_keep_the_last_response() {
    let raw = b"HTTP/1.1 301 Moved Permanently\r\nLocation: /final\r\n\r\nHTTP/2 200\r\nContent-Type: text/html\r\nX-Colon: a:b:c\r\njunk\r\n\r\n";
    let headers = parse_curl_headers(raw);
    assert_eq!(headers.len(), 2);
    assert_eq!(headers["X-Colon"], "a:b:c");
}

#[test]
fn public_addresses() {
    for (address, global) in [
        ("8.8.8.8", true),
        ("10.1.2.3", false),
        ("127.0.0.1", false),
        ("192.0.0.9", true),
        ("192.0.0.10", true),
        ("192.0.0.8", false),
        ("100.64.1.1", false),
        ("169.254.1.1", false),
        ("224.0.0.1", true),
        ("255.255.255.255", false),
        ("0.1.2.3", false),
        ("198.18.0.1", false),
        ("203.0.113.5", false),
        ("240.0.0.1", false),
        ("192.88.99.1", true),
        ("::1", false),
        ("::", false),
        ("::ffff:10.0.0.1", false),
        ("2606:4700::1111", true),
        ("fe80::1", false),
        ("fc00::1", false),
        ("2001:db8::1", false),
        ("2001::1", false),
        ("2001:1::1", true),
        ("2001:1::2", true),
        ("2001:3::1", true),
        ("2001:4:112::1", true),
        ("2001:20::1", true),
        ("2002::1", false),
        // NAT64 addresses carry an IPv4 address in their last 32 bits: 0.0.0.1, 8.8.8.8
        ("64:ff9b::1", false),
        ("64:ff9b::808:808", true),
        ("64:ff9b:1::1", false),
        ("100::1", false),
        ("3fff::1", false),
        ("ff02::1", true),
        ("::ffff:8.8.8.8", true),
        ("2001:2::1", false),
    ] {
        assert_eq!(is_global(address.parse().unwrap()), global, "{address}");
    }
}

#[test]
fn certificates_are_checked_unless_no_ssl() {
    // the fork's test_no_ssl_pool: the unverified pool for no_ssl, the verifying one by default
    let config = Config::default();
    assert!(agent(&config, true).config().tls_config().disable_verification());
    assert!(!agent(&config, false).config().tls_config().disable_verification());
}

/// The environment is the process's: the tests that change `http_proxy` take turns.
static PROXY_ENV: Mutex<()> = Mutex::new(());

fn with_proxy<T>(proxy: Option<&str>, check: impl FnOnce() -> T) -> T {
    let _turn = PROXY_ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let saved = std::env::var("http_proxy").ok();
    // SAFETY: the tests touching the environment hold PROXY_ENV, and nothing else in these
    // tests reads it meanwhile.
    unsafe {
        match proxy {
            Some(proxy) => std::env::set_var("http_proxy", proxy),
            None => std::env::remove_var("http_proxy"),
        }
    }
    let result = check();
    unsafe {
        match saved {
            Some(saved) => std::env::set_var("http_proxy", saved),
            None => std::env::remove_var("http_proxy"),
        }
    }
    result
}

#[test]
fn the_proxy_comes_from_the_environment() {
    // the fork's test_import_without_pysocks, test_import_with_pysocks and test_proxy_plumbing
    let config = Config::default();
    with_proxy(None, || {
        assert_eq!(proxy_url(), None);
        assert!(agent(&config, false).config().proxy().is_none());
        assert!(ssrf_active(&config));
    });
    with_proxy(Some("socks5://user:pass@localhost:1080"), || {
        assert_eq!(proxy_url().as_deref(), Some("socks5://user:pass@localhost:1080"));
        let agent = agent(&config, false);
        let proxy = agent.config().proxy().expect("a proxy");
        assert_eq!(proxy.uri().host(), Some("localhost"));
        assert_eq!(proxy.uri().port_u16(), Some(1080));
        // behind a proxy the address checked would be the proxy's
        assert!(!ssrf_active(&config));
    });
}

#[test]
fn retries_are_counted_as_urllib3_counts_them() {
    let config = Config::default();
    // a download: two in all, redirects among them; one read retry; no connect or other retry
    let mut retries = Retries::for_download(&config);
    assert!(retries.spend(Spent::Redirect));
    assert!(retries.spend(Spent::Redirect));
    assert!(!retries.spend(Spent::Redirect));
    assert!(!Retries::for_download(&config).spend(Spent::Connect));
    assert!(!Retries::for_download(&config).spend(Spent::Other));
    let mut retries = Retries::for_download(&config);
    assert!(retries.spend(Spent::Read));
    assert!(!retries.spend(Spent::Read));
    // a check: other failures spend the total only
    let mut retries = Retries::for_check(&config);
    assert!(retries.spend(Spent::Other));
    assert!(retries.spend(Spent::Other));
    assert!(!retries.spend(Spent::Other));
    // backoff: none after one failure, then the factor doubled, from the last redirect on
    let mut retries = Retries::for_download(&config);
    retries.spend(Spent::Status);
    assert_eq!(retries.backoff(), 0.0);
    retries.history.push(false);
    assert_eq!(retries.backoff(), 30.0);
    retries.history.push(true);
    assert_eq!(retries.backoff(), 0.0);
    // statuses retried: the transient ones, 413 with Retry-After while the total allows
    assert!(retries.retries_status(503, false));
    assert!(!retries.retries_status(413, false));
    assert!(retries.retries_status(413, true));
    retries.total = 0;
    assert!(!retries.retries_status(413, true));
}

#[test]
fn retry_after_values() {
    assert_eq!(retry_after_seconds("5"), Some(5.0));
    assert_eq!(retry_after_seconds(" 86400 "), Some(MAX_BACKOFF));
    assert_eq!(retry_after_seconds("0"), Some(0.0));
    // a date in the past waits nothing
    assert_eq!(retry_after_seconds("Wed, 21 Oct 2015 07:28:00 GMT"), Some(0.0));
    assert_eq!(retry_after_seconds("Wed, 21 Oct 2999 07:28:00 GMT"), Some(MAX_BACKOFF));
    assert_eq!(retry_after_seconds("soon"), None);
    assert_eq!(retry_after_seconds(""), None);
    assert_eq!(retry_after_seconds("1.5"), None);
}

#[test]
fn http_dates_as_python_reads_them() {
    // email.utils.mktime_tz(email.utils.parsedate_tz(value)) on Python 3.15
    for (value, timestamp) in [
        ("Wed, 21 Oct 2015 07:28:00 GMT", Some(1_445_412_480.0)),
        ("Wednesday, 21-Oct-15 07:28:00 GMT", Some(1_445_412_480.0)),
        ("21 Oct 2015 07:28 +0200", Some(1_445_405_280.0)),
        ("Oct 21 2015 07:28:00 -0500", Some(1_445_430_480.0)),
        ("Wed,21 Oct 2015 07:28:00 EST", Some(1_445_430_480.0)),
        ("21 Oct 70 1.2.3", Some(25_318_923.0)),
        ("Sun, 06 Nov 1994 08:49:37 -0000", Some(784_111_777.0)),
        ("garbage", None),
        ("", None),
        ("21 Oct 2015", None),
        ("40 Feb 2015 25:61:61 Z", Some(1_426_212_121.0)),
    ] {
        assert_eq!(http_date_timestamp(value), timestamp, "{value}");
    }
}

#[test]
fn hosts_compared_with_default_ports() {
    assert!(is_same_host("https://example.org/a", "https://EXAMPLE.org:443/b"));
    assert!(is_same_host("http://example.org", "http://example.org:80/"));
    assert!(!is_same_host("http://example.org", "https://example.org"));
    assert!(!is_same_host("https://example.org", "https://example.org:8443"));
    assert!(!is_same_host("https://example.org", "https://www.example.org"));
}
