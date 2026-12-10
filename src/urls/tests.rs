use super::*;

#[test]
fn a_url_splits_into_its_parts() {
    let parts = split(" \tHTTPS://user@Example.com:8080/a/b?q=1#top").unwrap();
    assert_eq!(parts.scheme, "https");
    assert_eq!(parts.netloc, "user@Example.com:8080");
    assert_eq!((parts.path.as_str(), parts.query.as_str(), parts.fragment.as_str()), ("/a/b", "q=1", "top"));
    assert_eq!(parts.hostname().as_deref(), Some("example.com"));
    assert_eq!(split("//cdn.example.com/x").unwrap().netloc, "cdn.example.com");
    assert_eq!(split("Breaking: news").unwrap().scheme, "breaking");
    assert!(split("http://[::1/").is_none());
}

#[test]
fn urls_worth_keeping() {
    for (url, valid) in [
        ("http://abc", false),
        ("https://www.ab", false),
        ("https://example.com", true),
        ("ftp://example.com", false),
        ("http://localhost:8000/x", true),
    ] {
        assert_eq!(is_valid_url(url), valid, "{url}");
    }
}

#[test]
fn the_base_of_a_url_is_its_scheme_and_host() {
    assert_eq!(base_url("https://a.example.com/x?y"), "https://a.example.com");
    assert_eq!(base_url("//cdn.example.com/x"), "cdn.example.com");
    assert_eq!(base_url("Breaking: news"), "breaking://");
    assert_eq!(base_url("plain"), "");
}

#[test]
fn urls_normalize_to_one_form() {
    for (url, normalized) in [
        (
            "HTTPS://WWW.Example.COM:443/a//b/../c?utm_source=x&b=2&a=1#frag",
            "https://www.example.com/a/b/../c?a=1&b=2#frag",
        ),
        ("http://example.com/", "http://example.com"),
        ("http://xn--bcher-kva.de/path?q=a b", "http://bücher.de/path?q=a+b"),
        ("https://example.com/p?a=&b", "https://example.com/p?b"),
        ("https://example.com/café/(x)", "https://example.com/caf%C3%A9/%28x%29"),
    ] {
        assert_eq!(normalize_url(&validate(url).unwrap()), normalized, "{url}");
    }
}

#[test]
fn the_registrable_domain_follows_the_icann_rules() {
    for (url, domain) in [
        ("https://edition.cnn.com/x", Some("cnn.com")),
        ("https://foo.blogspot.com/", Some("blogspot.com")),
        ("http://www.bbc.co.uk/news", Some("bbc.co.uk")),
        ("http://192.168.0.1:8080/", Some("192.168.0.1")),
        ("https://example.com.", Some("example.com")),
        ("http://localhost/", None),
    ] {
        assert_eq!(extract_domain(url).as_deref(), domain, "{url}");
    }
}

#[test]
fn references_resolve_against_a_base() {
    for (base, reference, joined) in [
        ("https://a.com/b/c/d.html", "../img/x.jpg", "https://a.com/b/img/x.jpg"),
        ("https://a.com/b/", "./x.jpg", "https://a.com/b/x.jpg"),
        ("https://a.com", "x.jpg", "https://a.com/x.jpg"),
        ("https://a.com/b/c", "//cdn.a.com/x.jpg", "https://cdn.a.com/x.jpg"),
        ("https://a.com/b/c", "data:image/png;base64,AAA", "data:image/png;base64,AAA"),
        ("https://a.com/b/c?q=1", "?z=2", "https://a.com/b/c?z=2"),
        ("https://a.com/a b/c", "My Image.jpg", "https://a.com/a b/My Image.jpg"),
    ] {
        assert_eq!(join(base, reference), joined, "{base} + {reference}");
    }
}
