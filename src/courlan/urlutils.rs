//! Parts of URLs: the domain and its label, the host and the path, the forms a known link can
//! take.

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::pattern::Pattern;
use crate::urls::{
    base_url, canonical_ip, registrable_parts, split, split_markup_url, split_port, strip_trailing_dot, unicode_host,
};

static FEED_WHITELIST: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i("(?:feed(?:burner|proxy))"));

/// The domain's label and the registrable domain of a URL ("www.example.co.uk": "example" and
/// "example.co.uk"); an IP address for both when the host is one.
pub fn get_tldinfo(url: &str) -> (Option<String>, Option<String>) {
    if url.is_empty() {
        return (None, None);
    }
    let parts = split_markup_url(url);
    let host = parts.hostname().map(|host| strip_trailing_dot(&host));
    if let Some(host) = &host
        && (host.contains(':') || host.ends_with(|ch: char| ch.is_ascii_digit()))
        && let Some(address) = canonical_ip(host)
    {
        return (Some(address.clone()), Some(address));
    }
    if parts.netloc.matches(':').count() >= 2 {
        let netloc_host = strip_trailing_dot(parts.netloc.rsplit('@').next().unwrap_or(""));
        if netloc_host.matches(':').count() >= 2
            && let Some(address) = canonical_ip(&netloc_host)
        {
            return (Some(address.clone()), Some(address));
        }
    }
    match host.as_deref().and_then(registrable_parts) {
        Some((label, domain)) => (Some(label), Some(domain)),
        None => (None, None),
    }
}

/// The registrable domain of a URL (by the ICANN section of the public suffix list), None when it
/// has none or when it or its label is blacklisted.
pub fn extract_domain(url: &str, blacklist: Option<&HashSet<String>>) -> Option<String> {
    let (label, domain) = get_tldinfo(url);
    let domain = domain?;
    if let Some(blacklist) = blacklist
        && (label.as_ref().is_some_and(|label| blacklist.contains(label)) || blacklist.contains(&domain))
    {
        return None;
    }
    Some(domain)
}

/// The scheme and the network location of a URL.
pub fn get_base_url(url: &str) -> String {
    base_url(url)
}

/// The URL with its host in ASCII (punycode), as HTTP clients fetch it; a host that has no such form stays.
pub fn get_ascii_url(url: &str) -> String {
    let Some(parts) = split(url).filter(|parts| !parts.netloc.is_ascii()) else { return url.to_owned() };
    let (userinfo, hostport) = match parts.netloc.rsplit_once('@') {
        Some((user, host)) => (format!("{user}@"), host),
        None => (String::new(), parts.netloc.as_str()),
    };
    let (host, _) = split_port(hostport);
    let Ok(ascii) = idna::domain_to_ascii(host) else { return url.to_owned() };
    let netloc = format!("{userinfo}{ascii}{}", &hostport[host.len()..]);
    url.replacen(&parts.netloc, &netloc, 1)
}

/// The registrable domain and the scheme with the host of a URL.
pub fn get_hostinfo(url: &str) -> (Option<String>, String) {
    (extract_domain(url, None), get_base_url(url))
}

/// The links holding the filter's text (else the feed proxies), once each and sorted.
pub fn filter_urls(links: &[String], urlfilter: Option<&str>) -> Vec<String> {
    let mut kept: Vec<String> = match urlfilter {
        Some(filter) => {
            let matching: Vec<String> = links.iter().filter(|link| link.contains(filter)).cloned().collect();
            if matching.is_empty() {
                links.iter().filter(|link| FEED_WHITELIST.is_match(link)).cloned().collect()
            } else {
                matching
            }
        }
        None => links.to_vec(),
    };
    kept.sort();
    kept.dedup();
    kept
}

/// A host in the form hosts are compared in (punycode decoded).
pub fn compared_host(host: Option<&str>) -> Option<String> {
    host.filter(|host| !host.is_empty()).map(unicode_host)
}

/// The URL with the other of http and https.
pub fn swap_scheme(url: &str) -> String {
    match url.strip_prefix("https") {
        Some(rest) => format!("http{rest}"),
        None => format!("https{}", &url[4.min(url.len())..]),
    }
}

/// The URL with a trailing slash, or without its trailing slashes.
pub fn slash_variant(url: &str) -> String {
    if url.ends_with('/') { url.trim_end_matches('/').to_owned() } else { format!("{url}/") }
}

/// Whether the link or one of its variants (trailing slash, the other protocol) is known.
pub fn is_known_link(link: &str, known: &impl Fn(&str) -> bool) -> bool {
    if link.is_empty() {
        return false;
    }
    if known(link) || known(&slash_variant(link)) {
        return true;
    }
    if !link.starts_with("http") {
        return false;
    }
    let swapped = swap_scheme(link);
    known(&swapped) || known(&slash_variant(&swapped))
}
