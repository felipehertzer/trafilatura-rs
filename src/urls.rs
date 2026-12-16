//! URLs as the metadata reads them: the parts of a URL (RFC 3986), whether it is one worth
//! keeping, its normalized form, its registrable domain, and a reference resolved against it.

use std::fmt::Write;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::LazyLock;

use psl::{List, Psl, Type};

use crate::pattern::Pattern;

/// The five parts of a URL. Empty when absent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parts {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

impl Parts {
    /// The host: no user information, no port, small letters (up to a `%`, which starts an IPv6
    /// zone kept as written); an IPv6 address without brackets.
    pub fn hostname(&self) -> Option<String> {
        let hostinfo = self.netloc.rsplit_once('@').map_or(self.netloc.as_str(), |(_, host)| host);
        let host = if let Some((_, bracketed)) = hostinfo.split_once('[') {
            bracketed.split_once(']').map_or(bracketed, |(inside, _)| inside)
        } else {
            hostinfo.split_once(':').map_or(hostinfo, |(host, _)| host)
        };
        let lowered = match host.split_once('%') {
            Some((name, zone)) => format!("{}%{zone}", name.to_lowercase()),
            None => host.to_lowercase(),
        };
        Some(lowered).filter(|host| !host.is_empty())
    }

    /// The parts written back as a URL.
    pub fn unsplit(&self) -> String {
        let mut url = self.path.clone();
        if !self.netloc.is_empty() {
            if !url.is_empty() && !url.starts_with('/') {
                url.insert(0, '/');
            }
            url = format!("//{}{url}", self.netloc);
        } else if url.starts_with("//")
            || (!self.scheme.is_empty()
                && USES_NETLOC.contains(&self.scheme.as_str())
                && (url.is_empty() || url.starts_with('/')))
        {
            url = format!("//{url}");
        }
        if !self.scheme.is_empty() {
            url = format!("{}:{url}", self.scheme);
        }
        if !self.query.is_empty() {
            url = format!("{url}?{}", self.query);
        }
        if !self.fragment.is_empty() {
            url = format!("{url}#{}", self.fragment);
        }
        url
    }
}

/// The schemes whose URLs have a network location.
pub const USES_NETLOC: &[&str] = &[
    "",
    "ftp",
    "http",
    "gopher",
    "nntp",
    "telnet",
    "imap",
    "wais",
    "file",
    "mms",
    "https",
    "shttp",
    "snews",
    "prospero",
    "rtsp",
    "rtsps",
    "rtspu",
    "rsync",
    "svn",
    "svn+ssh",
    "sftp",
    "nfs",
    "git",
    "git+ssh",
    "ws",
    "wss",
    "itms-services",
];

/// The schemes whose URLs relative references resolve against.
const USES_RELATIVE: &[&str] = &[
    "", "ftp", "http", "gopher", "nntp", "imap", "wais", "file", "https", "shttp", "mms", "prospero", "rtsp", "rtsps",
    "rtspu", "sftp", "svn", "svn+ssh", "ws", "wss",
];

fn is_scheme_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.')
}

/// The parts of a URL, each None when its delimiter is absent (an empty query differs from no
/// query).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Components {
    pub scheme: Option<String>,
    pub netloc: Option<String>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl Components {
    /// The components written back as a URL, each delimiter where its component is defined.
    pub fn unsplit(&self) -> String {
        let mut url = self.path.clone();
        if let Some(netloc) = &self.netloc {
            if !url.is_empty() && !url.starts_with('/') {
                url.insert(0, '/');
            }
            url = format!("//{netloc}{url}");
        } else if url.starts_with("//") {
            url = format!("//{url}");
        }
        if let Some(scheme) = self.scheme.as_deref().filter(|scheme| !scheme.is_empty()) {
            url = format!("{scheme}:{url}");
        }
        if let Some(query) = &self.query {
            url = format!("{url}?{query}");
        }
        if let Some(fragment) = &self.fragment {
            url = format!("{url}#{fragment}");
        }
        url
    }
}

/// The components of a URL; None when its brackets do not hold an IPv6 address.
pub fn split_components(url: &str) -> Option<Components> {
    let trimmed = url.trim_start_matches(|ch: char| ch <= ' ');
    let cleaned: String = trimmed.chars().filter(|ch| !matches!(ch, '\t' | '\r' | '\n')).collect();
    let mut rest = cleaned.as_str();
    let mut parts = Components::default();
    if let Some(colon) = rest.find(':')
        && colon > 0
        && rest.starts_with(|ch: char| ch.is_ascii_alphabetic())
        && rest[..colon].chars().all(is_scheme_char)
    {
        parts.scheme = Some(rest[..colon].to_ascii_lowercase());
        rest = &rest[colon + 1..];
    }
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let netloc = &after[..end];
        rest = &after[end..];
        if netloc.contains('[') != netloc.contains(']') {
            return None;
        }
        if let Some((_, bracketed)) = netloc.split_once('[') {
            let inside = bracketed.split_once(']').map_or(bracketed, |(inside, _)| inside);
            let address = inside.split_once('%').map_or(inside, |(address, _)| address);
            if !inside.starts_with(['v', 'V']) && address.parse::<Ipv6Addr>().is_err() {
                return None;
            }
        }
        parts.netloc = Some(netloc.to_owned());
    }
    if let Some((before, fragment)) = rest.split_once('#') {
        parts.fragment = Some(fragment.to_owned());
        rest = before;
    }
    if let Some((before, query)) = rest.split_once('?') {
        parts.query = Some(query.to_owned());
        rest = before;
    }
    parts.path = rest.to_owned();
    Some(parts)
}

/// The parts of a URL; None when its brackets do not hold an IPv6 address.
pub fn split(url: &str) -> Option<Parts> {
    let components = split_components(url)?;
    Some(Parts {
        scheme: components.scheme.unwrap_or_default(),
        netloc: components.netloc.unwrap_or_default(),
        path: components.path,
        query: components.query.unwrap_or_default(),
        fragment: components.fragment.unwrap_or_default(),
    })
}

static NUMERIC_AMPERSAND: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("&#0*38;|&#x0*26;"));

/// The parts of a URL written in markup, with its escaped ampersands as ampersands; empty parts
/// for one that does not split.
pub(crate) fn split_markup_url(url: &str) -> Parts {
    let url = NUMERIC_AMPERSAND.replace_all(&url.replace("&amp;", "&"), "&").into_owned();
    split(&url).unwrap_or_default()
}

/// The scheme and network location of a URL ("https://example.org"); only the network location
/// without a scheme; empty without either.
pub fn base_url(url: &str) -> String {
    let parts = split_markup_url(url);
    if parts.scheme.is_empty() { parts.netloc } else { format!("{}://{}", parts.scheme, parts.netloc) }
}

/// The parts of a URL worth keeping: http(s), with a network location that can be a host.
pub fn validate(url: &str) -> Option<Parts> {
    let parts = split(url)?;
    if !matches!(parts.scheme.as_str(), "http" | "https") {
        return None;
    }
    let netloc = &parts.netloc;
    let length = netloc.chars().count();
    if length < 4
        || (netloc.to_lowercase().starts_with("www.") && length < 8)
        || (!netloc.contains('.') && !netloc.contains(':'))
    {
        return None;
    }
    Some(parts)
}

/// Whether a URL is one worth keeping.
pub fn is_valid_url(url: &str) -> bool {
    validate(url).is_some()
}

/// A host without one final dot (also before a port); two dots stay.
pub(crate) fn strip_trailing_dot(host: &str) -> String {
    if host.ends_with('.') && !host.ends_with("..") {
        return host[..host.len() - 1].to_owned();
    }
    if let Some((head, tail)) = host.rsplit_once(':')
        && !host.contains('@')
        && head.ends_with('.')
        && !head.ends_with("..")
    {
        return format!("{}:{tail}", &head[..head.len() - 1]);
    }
    host.to_owned()
}

pub(crate) fn canonical_ip(candidate: &str) -> Option<String> {
    candidate.parse::<IpAddr>().ok().map(|address| address.to_string())
}

static NUMERIC_LABEL: LazyLock<Pattern> = LazyLock::new(|| Pattern::whole("[0-9]+|0[xX][0-9a-fA-F]*", false));

/// The registrable domain of a host by the ICANN section of the public suffix list
/// ("edition.cnn.com" gives "cnn.com", "foo.blogspot.com" gives "blogspot.com"); a host that is
/// itself a public suffix is its own domain.
pub fn registrable_domain(host: &str) -> Option<String> {
    if host.is_empty() || host.contains(':') || host.contains("..") {
        return None;
    }
    let labels: Vec<&str> = host.trim_matches('.').split('.').collect();
    if labels.len() < 2 || NUMERIC_LABEL.is_match(labels[labels.len() - 1]) {
        return None;
    }
    let ascii: Vec<String> = labels
        .iter()
        .map(|label| {
            let lowered = label.to_lowercase();
            if lowered.is_ascii() { lowered } else { idna::domain_to_ascii(&lowered).unwrap_or(lowered) }
        })
        .collect();
    let suffix_labels = icann_suffix_labels(&ascii);
    if suffix_labels >= labels.len() {
        return Some(labels.join("."));
    }
    Some(labels[labels.len() - suffix_labels - 1..].join("."))
}

/// The domain label and the registrable domain of a host ("www.example.co.uk": "example" and
/// "example.co.uk"); a host that is itself a public suffix is both.
pub fn registrable_parts(host: &str) -> Option<(String, String)> {
    if host.is_empty() || host.contains(':') || host.contains("..") {
        return None;
    }
    let labels: Vec<&str> = host.trim_matches('.').split('.').collect();
    if labels.len() < 2 || NUMERIC_LABEL.is_match(labels[labels.len() - 1]) {
        return None;
    }
    let ascii: Vec<String> = labels
        .iter()
        .map(|label| {
            let lowered = label.to_lowercase();
            if lowered.is_ascii() { lowered } else { idna::domain_to_ascii(&lowered).unwrap_or(lowered) }
        })
        .collect();
    let suffix_labels = icann_suffix_labels(&ascii);
    if suffix_labels >= labels.len() {
        let domain = labels.join(".");
        return Some((domain.clone(), domain));
    }
    let start = labels.len() - suffix_labels - 1;
    Some((labels[start].to_owned(), labels[start..].join(".")))
}

/// How many labels the longest ICANN public suffix of a host takes; a private rule (a hosting
/// company's) gives way to the ICANN rule under it.
fn icann_suffix_labels(labels: &[String]) -> usize {
    let mut considered = labels;
    loop {
        let info = List.find(considered.iter().rev().map(|label| label.as_bytes()));
        let suffix = &considered[considered.len() - count_labels(considered, info.len)..];
        match info.typ {
            Some(Type::Private) if suffix.len() > 1 => considered = &suffix[1..],
            _ => return suffix.len().max(1),
        }
    }
}

/// How many of the last labels make up `length` bytes with their dots.
fn count_labels(labels: &[String], length: usize) -> usize {
    let mut taken = 0;
    let mut bytes = 0;
    for label in labels.iter().rev() {
        if bytes >= length {
            break;
        }
        bytes += label.len() + usize::from(taken > 0);
        taken += 1;
    }
    taken
}

/// A URL's registrable domain, or its IP address.
pub fn extract_domain(url: &str) -> Option<String> {
    let parts = split_markup_url(url);
    let host = parts.hostname().map(|host| strip_trailing_dot(&host));
    if let Some(host) = &host
        && (host.contains(':') || host.ends_with(|ch: char| ch.is_ascii_digit()))
        && let Some(address) = canonical_ip(host)
    {
        return Some(address);
    }
    if parts.netloc.matches(':').count() >= 2 {
        let netloc_host = strip_trailing_dot(parts.netloc.rsplit('@').next().unwrap_or(""));
        if netloc_host.matches(':').count() >= 2
            && let Some(address) = canonical_ip(&netloc_host)
        {
            return Some(address);
        }
    }
    registrable_domain(&host?)
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'~')
}

/// Bytes percent-encoded but for the unreserved characters and `safe`.
pub(crate) fn percent_encode(bytes: &[u8], safe: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        if is_unreserved(byte) || safe.contains(&byte) {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Percent-escapes decoded.
pub(crate) fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && bytes.get(index + 1..index + 3).is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
        {
            let pair = std::str::from_utf8(&bytes[index + 1..index + 3]).expect("hex digits");
            out.push(u8::from_str_radix(pair, 16).expect("hex digits"));
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    out
}

/// Percent-escapes decoded, a plus as a space.
pub(crate) fn form_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => out.push(b' '),
            b'%' if bytes.get(index + 1..index + 3).is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit)) => {
                let pair = std::str::from_utf8(&bytes[index + 1..index + 3]).expect("hex digits");
                out.push(u8::from_str_radix(pair, 16).expect("hex digits"));
                index += 2;
            }
            other => out.push(other),
        }
        index += 1;
    }
    out
}

/// A form value encoded again: spaces as pluses.
pub(crate) fn form_encode(bytes: &[u8]) -> String {
    percent_encode(bytes, b" ").replace(' ', "+")
}

pub(crate) static TRACKERS: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        r"^(?:dc|fbc|gc|twc|yc|ysc)lid|^(?:click|gbra|msclk|igsh|partner|wbra)id|^(?:ads?|mc|ga|gs|itm|mkt|ml|mtm|oly|pk|utm|vero)_|(?:\b|_)(?:aff|affi|affiliate|campaign|cl?id|eid|ga|gl|kwd|keyword|medium|ref|referr?er|session|source|uid|xtor)",
    )
});

/// A query without its trackers, its keys sorted, every key and value encoded alike.
fn clean_query(query: &str) -> String {
    let mut keys: Vec<(Vec<u8>, Vec<Vec<u8>>)> = Vec::new();
    for segment in query.split('&').filter(|segment| !segment.is_empty()) {
        let (key, value) = segment.split_once('=').map_or((segment, ""), |(key, value)| (key, value));
        let (key, value) = (form_decode(key), form_decode(value));
        if !value.is_empty() || !segment.contains('=') {
            match keys.iter_mut().find(|(existing, _)| *existing == key) {
                Some((_, values)) => values.push(value),
                None => keys.push((key, vec![value])),
            }
        }
    }
    keys.sort_by(|a, b| String::from_utf8_lossy(&a.0).cmp(&String::from_utf8_lossy(&b.0)));
    let mut params = Vec::new();
    for (key, values) in keys {
        if TRACKERS.is_match(&String::from_utf8_lossy(&key).to_lowercase()) {
            continue;
        }
        let key = form_encode(&key);
        params.extend(
            values
                .iter()
                .map(|value| if value.is_empty() { key.clone() } else { format!("{key}={}", form_encode(value)) }),
        );
    }
    params.join("&")
}

const PART_SAFE: &[u8] = b"/%!=:,-";

fn normalize_fragment(fragment: &str) -> String {
    let mut fragment = fragment.to_owned();
    if fragment.contains('=') {
        if fragment.contains('&') {
            fragment = clean_query(&fragment);
        } else if TRACKERS.is_match(&fragment) {
            fragment.clear();
        }
    }
    percent_encode(fragment.as_bytes(), PART_SAFE)
}

static REPEATED_SLASHES: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("/+"));

/// A path with its slashes single, no leading `/..`, percent-encoded alike.
pub(crate) fn normalize_path(path: &str) -> String {
    let collapsed = REPEATED_SLASHES.replace_all(path, "/").into_owned();
    let mut rest = collapsed.as_str();
    while let Some(after) = rest.strip_prefix("/..") {
        if !(after.is_empty() || after.starts_with('/')) {
            break;
        }
        rest = after;
    }
    percent_encode(rest.as_bytes(), PART_SAFE)
}

/// A host with its punycode labels decoded.
pub(crate) fn unicode_host(host: &str) -> String {
    if !host.contains("xn--") {
        return host.to_owned();
    }
    host.split('.')
        .map(|label| {
            if label.starts_with("xn--") {
                let (decoded, result) = idna::domain_to_unicode(label);
                if result.is_ok() { decoded } else { label.to_owned() }
            } else {
                label.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// A port split off a host: a trailing decimal one.
pub(crate) fn split_port(hostport: &str) -> (&str, &str) {
    match hostport.rsplit_once(':') {
        Some((host, port))
            if (!host.contains(':') || host.ends_with(']'))
                && (port.is_empty() || port.chars().all(|ch| ch.is_ascii_digit())) =>
        {
            (host, port)
        }
        _ => (hostport, ""),
    }
}

/// A URL in one form: scheme and host in small letters, punycode decoded, no default port, the
/// path's slashes single and its characters encoded alike, the query without trackers and sorted.
pub fn normalize_url(parts: &Parts) -> String {
    let (userinfo, hostport) =
        parts.netloc.rsplit_once('@').map_or(("", parts.netloc.as_str()), |(user, host)| (user, host));
    let hostport = hostport.to_lowercase();
    let (host, written_port) = split_port(&hostport);
    let mut port = written_port.trim_start_matches('0').to_owned();
    if port.is_empty() && !written_port.is_empty() {
        port = "0".to_owned();
    }
    let host = match host.strip_prefix('[').and_then(|inner| inner.strip_suffix(']')).and_then(canonical_ip) {
        Some(address) => format!("[{address}]"),
        None => unicode_host(&strip_trailing_dot(host)),
    };
    let scheme = parts.scheme.to_lowercase();
    let default_port = match scheme.as_str() {
        "http" => Some("80"),
        "https" => Some("443"),
        _ => None,
    };
    if default_port == Some(port.as_str()) {
        port.clear();
    }
    let hostport = if port.is_empty() { host } else { format!("{host}:{port}") };
    let netloc = if userinfo.is_empty() { hostport } else { format!("{userinfo}@{hostport}") };
    let query = clean_query(&parts.query);
    let fragment = normalize_fragment(&parts.fragment);
    let mut path = normalize_path(&parts.path);
    if !query.is_empty() && path.is_empty() {
        path = "/".to_owned();
    } else if path == "/" && query.is_empty() && fragment.is_empty() {
        path.clear();
    }
    Parts { scheme, netloc, path, query, fragment }.unsplit()
}

/// The path without its `.` and `..` segments (RFC 3986, 5.2.4).
pub(crate) fn remove_dot_segments(path: &str) -> String {
    let mut input = path.to_owned();
    let mut output = String::with_capacity(path.len());
    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix("../").or_else(|| input.strip_prefix("./")) {
            input = rest.to_owned();
        } else if input.starts_with("/./") {
            input.replace_range(..3, "/");
        } else if input == "/." {
            input = "/".to_owned();
        } else if input.starts_with("/../") || input == "/.." {
            let end = if input == "/.." { 3 } else { 4 };
            input.replace_range(..end, "/");
            output.truncate(output.rfind('/').unwrap_or(0));
        } else if input == "." || input == ".." {
            input.clear();
        } else {
            let start = usize::from(input.starts_with('/'));
            let end = input[start..].find('/').map_or(input.len(), |slash| slash + start);
            output.push_str(&input[..end]);
            input.replace_range(..end, "");
        }
    }
    output
}

/// A reference resolved against a base URL (RFC 3986, 5.2.2); one with a scheme of its own other
/// than the base's stays as written.
pub fn join(base: &str, reference: &str) -> String {
    if base.is_empty() {
        return reference.to_owned();
    }
    if reference.is_empty() {
        return base.to_owned();
    }
    let (Some(base_parts), Some(parts)) = (split(base), split(reference)) else { return reference.to_owned() };
    if !parts.scheme.is_empty() && parts.scheme != base_parts.scheme {
        return reference.to_owned();
    }
    let mut target = Parts { scheme: base_parts.scheme.clone(), fragment: parts.fragment, ..Parts::default() };
    if !parts.netloc.is_empty() {
        target.netloc = parts.netloc;
        target.path = remove_dot_segments(&parts.path);
        target.query = parts.query;
    } else {
        target.netloc = base_parts.netloc.clone();
        if parts.path.is_empty() {
            target.path = base_parts.path;
            target.query = if parts.query.is_empty() { base_parts.query } else { parts.query };
        } else {
            let merged = if parts.path.starts_with('/') {
                parts.path
            } else if !base_parts.netloc.is_empty() && base_parts.path.is_empty() {
                format!("/{}", parts.path)
            } else {
                match base_parts.path.rfind('/') {
                    Some(slash) => format!("{}{}", &base_parts.path[..=slash], parts.path),
                    None => parts.path,
                }
            };
            target.path = remove_dot_segments(&merged);
            target.query = parts.query;
        }
    }
    target.unsplit()
}

/// A link resolved against the page as the extraction keeps it: a reference with a host of its
/// own stays as written (its dot segments too), a relative path joins the base's directory
/// without the empty segments that would double its slashes, `..` past the root is dropped, and
/// an empty query or fragment of the reference stays (RFC 3986 tells it from an absent one).
pub fn join_link(base: &str, reference: &str) -> String {
    if base.is_empty() {
        return reference.to_owned();
    }
    if reference.is_empty() {
        return base.to_owned();
    }
    let (Some(base_parts), Some(parts)) = (split_components(base), split_components(reference)) else {
        return reference.to_owned();
    };
    let scheme = parts.scheme.clone().or_else(|| base_parts.scheme.clone());
    if scheme != base_parts.scheme || scheme.as_deref().is_some_and(|scheme| !USES_RELATIVE.contains(&scheme)) {
        return reference.to_owned();
    }
    let mut netloc = parts.netloc.clone();
    if scheme.as_deref().is_none_or(|scheme| USES_NETLOC.contains(&scheme)) {
        if netloc.as_deref().is_some_and(|netloc| !netloc.is_empty()) {
            return Components { scheme, ..parts }.unsplit();
        }
        netloc = base_parts.netloc.clone();
    }
    if parts.path.is_empty() {
        let (mut query, mut fragment) = (parts.query, parts.fragment);
        if query.is_none() {
            query = base_parts.query;
            if fragment.is_none() {
                fragment = base_parts.fragment;
            }
        }
        return Components { scheme, netloc, path: base_parts.path, query, fragment }.unsplit();
    }
    let segments: Vec<&str> = if parts.path.starts_with('/') {
        parts.path.split('/').collect()
    } else {
        let mut directory: Vec<&str> = base_parts.path.split('/').collect();
        if directory.last() != Some(&"") {
            directory.pop();
        }
        directory.extend(parts.path.split('/'));
        match directory.len() {
            0..=2 => directory,
            length => {
                let mut kept = vec![directory[0]];
                kept.extend(directory[1..length - 1].iter().filter(|segment| !segment.is_empty()));
                kept.push(directory[length - 1]);
                kept
            }
        }
    };
    let mut resolved: Vec<&str> = Vec::new();
    for segment in &segments {
        match *segment {
            ".." => {
                resolved.pop();
            }
            "." => {}
            segment => resolved.push(segment),
        }
    }
    if matches!(segments.last(), Some(&".") | Some(&"..")) {
        resolved.push("");
    }
    let path = match resolved.join("/") {
        path if path.is_empty() => "/".to_owned(),
        path => path,
    };
    Components { scheme, netloc, path, query: parts.query, fragment: parts.fragment }.unsplit()
}

/// A link made absolute against the base URL (as courlan's `fix_relative_urls` does): one with
/// another host as written, given the base's scheme if it has none; None when either URL does not
/// split (brackets that hold no IPv6 address).
pub fn fix_relative_urls(base: &str, url: &str) -> Option<String> {
    if url.starts_with('{') {
        return Some(url.to_owned());
    }
    let base_parts = split(base)?;
    let parts = split(url)?;
    if !parts.netloc.is_empty() && parts.netloc != base_parts.netloc {
        if !parts.scheme.is_empty() {
            return Some(url.to_owned());
        }
        let scheme = if base_parts.scheme.is_empty() { "http".to_owned() } else { base_parts.scheme };
        return Some(Parts { scheme, ..parts }.unsplit());
    }
    Some(join_link(base, url))
}

#[cfg(test)]
mod tests;
