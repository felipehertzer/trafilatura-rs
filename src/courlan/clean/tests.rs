use super::*;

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
        assert_eq!(normalize_url(url, false, None, true).unwrap(), normalized, "{url}");
    }
}
