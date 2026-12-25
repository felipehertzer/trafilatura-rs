use super::*;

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
    with_proxy(None, || {
        assert!(agent(&config, true).unwrap().config().tls_config().disable_verification());
        assert!(!agent(&config, false).unwrap().config().tls_config().disable_verification());
    });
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
        assert!(proxy().unwrap().is_none());
        let agent = agent(&config, false).unwrap();
        assert!(agent.config().proxy().is_none());
        // the guard keeps public addresses only
        assert!(matches!(agent.get("http://127.0.0.1:9/").call(), Err(ureq::Error::HostNotFound)));
    });
    with_proxy(Some("socks5://user:pass@localhost:1080"), || {
        let agent = agent(&config, false).unwrap();
        let proxy = agent.config().proxy().expect("a proxy");
        assert_eq!(proxy.uri().host(), Some("localhost"));
        assert_eq!(proxy.uri().port_u16(), Some(1080));
    });
}

#[test]
fn an_unusable_proxy_fails_the_request_instead_of_being_left_out() {
    let config = Config::default();
    for value in ["http://user:pa^ss@proxy.example:8080", "gopher://proxy.example:70"] {
        with_proxy(Some(value), || {
            let error = agent(&config, false).unwrap_err();
            assert_eq!(error, "http_proxy is not the address of a proxy");
            assert!(matches!(Network::new().send("http://127.0.0.1:9/", false, &config), Ok(None)));
        });
    }
}

#[test]
fn a_host_outside_ascii_is_requested_in_punycode() {
    for (url, target) in [
        ("https://bücher.de/über uns?q=ä", "https://xn--bcher-kva.de/%C3%BCber%20uns?q=%C3%A4"),
        ("https://xn--bcher-kva.de/a", "https://xn--bcher-kva.de/a"),
        ("http://user:pass@Bücher.de:8080/", "http://user:pass@xn--bcher-kva.de:8080/"),
        ("https://example.org/a", "https://example.org/a"),
    ] {
        assert_eq!(request_target(url).0, target);
        assert!(request_target(url).0.parse::<ureq::http::Uri>().is_ok());
    }
}

#[test]
fn results_are_handed_over_while_the_others_download() {
    let urls: Vec<String> = ["a", "b", "c", "d", "e"].map(str::to_owned).to_vec();
    let (seen, first) = std::sync::mpsc::channel();
    let first = Mutex::new(first);
    // the last download only ends once the first result was handled
    let worker = |url: &str| {
        url != "e" || first.lock().unwrap().recv_timeout(Duration::from_secs(10)).is_ok_and(|url: String| url == "a")
    };
    let mut handled = Vec::new();
    buffered(&urls, 1, worker, |url, in_time| {
        assert!(in_time, "{url}");
        handled.push(url.to_owned());
        let _ = seen.send(url.to_owned());
    });
    assert_eq!(handled, urls);
}

#[test]
fn retries_are_counted_as_urllib3_counts_them() {
    let config = Config::default();
    // MAX_REDIRECTS redirects, one read retry, no connect or other retry, no total
    let mut retries = Retries::new(&config);
    assert!(retries.spend(Spent::Redirect));
    assert!(retries.spend(Spent::Redirect));
    assert!(!retries.spend(Spent::Redirect));
    assert!(!Retries::new(&config).spend(Spent::Connect));
    assert!(!Retries::new(&config).spend(Spent::Other));
    let mut retries = Retries::new(&config);
    assert!(retries.spend(Spent::Read));
    assert!(!retries.spend(Spent::Read));
    // reads and redirects counted apart
    let mut retries = Retries::new(&config);
    assert!(retries.spend(Spent::Read));
    assert!(retries.spend(Spent::Redirect));
    assert!(retries.spend(Spent::Redirect));
    // no redirect allowed: the first one exhausts the retries
    let mut config = Config::default();
    config.set("MAX_REDIRECTS", "0");
    assert!(!Retries::new(&config).spend(Spent::Redirect));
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
    // more digits than Python's int() reads
    assert_eq!(retry_after_seconds(&"9".repeat(5000)), None);
    assert_eq!(retry_after_seconds(&"9".repeat(4300)), Some(MAX_BACKOFF));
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
