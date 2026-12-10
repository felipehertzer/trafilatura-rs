//! Whether a URL is one to keep: its form, its host, its extension, its language cues, whether
//! it is a navigation page, a feed or a page not worth crawling.

use std::sync::LazyLock;

use super::settings::langcodes_score;
use crate::pattern::Pattern;
use crate::urls::{canonical_ip, strip_trailing_dot};

/// A host name and an optional port.
static VALID_DOMAIN_PORT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(concat!(
        r"^(?:[a-zA-Z0-9](?:[a-zA-Z0-9_-]{0,61}[A-Za-z0-9])?\.)+[A-Za-z0-9][A-Za-z0-9_-]{0,61}[A-Za-z]",
        r"(:(6553[0-5]|655[0-2][0-9]|65[0-4][0-9]{2}|6[0-4][0-9]{3}|[1-5][0-9]{4}|[1-9][0-9]{0,3}))?$"
    ))
});

/// Feeds and archives, at the end of the path.
static FEED_FILTER: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"(?:/(?:feed|rss)|_archive\.html)/*$"));
/// The structure of a site: WordPress folders, tags, categories, authors, pages.
static SITE_STRUCTURE: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(concat!(
        r"/(?:wp-(?:admin|content|includes|json|themes)|",
        r"paged?|seite|search|suche|gall?er[a-z]{1,2}|labels|",
        r"archives|uploads|modules|attachment|oembed)/|",
        r"[/_-](?:tags?|schlagwort|[ck]ategor[a-z]{1,2}|[ck]at|auth?or|user)/[^/]+/?$"
    ))
});
/// Date archives.
static SITE_DATES: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"[^0-9]/[0-9]+/[0-9]+/$|[^0-9]/(?:19|20)[0-9]{2}/$"));
const IMAGE_MARKER: &str = r"[/-](img|jpg|png)(\b|_)";
const FILE_EXTENSION: &str = concat!(
    r"\.(atom|json|css|xml|js|jpg|jpeg|png|svg|gif|tiff|pdf|ogg|mp3|m4a|aac|",
    r"avi|mp4|mov|web[mp]|flv|ico|pls|zip|tar|gz|iso|swf|woff|eot|ttf)\b"
);
static IMAGE_MARKER_PATTERN: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(IMAGE_MARKER));
static FILE_EXTENSION_PATTERN: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(FILE_EXTENSION));
static FILE_TYPE: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled_i(&format!("{FILE_EXTENSION}|{IMAGE_MARKER}")));
static ADULT_AND_VIDEOS: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(concat!(
        r"[/_-](?:bild-?kontakte|fick|gangbang|incest|live-?cams?|live-?chat|",
        r"porno?|sexcam|sexyeroti[ck]|swinger|x{3})\b"
    ))
});

/// A language code first in the path.
static PATH_LANG_FILTER: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled_i(r"^https?://[^/]+/[a-z]{2}(?:[_-][a-z]{2})?(?:/|$)"));
static ALL_PATH_LANGS: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"/([a-z]{2})(?:[_-][a-z]{2})?(?=/)"));
static ALL_PATH_LANGS_NO_TRAILING: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled_i(r"/([a-z]{2})(?:[_-][a-z]{2})?(?=/|$)"));
/// A language code as the first label of the host.
static HOST_LANG_FILTER: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled_i(r"^https?://([a-z]{2})\.(?:[^.]{4,})\.(?:[^.]+)(?:\.[^.]+)?(?:/|$)"));

static NAVIGATION_FILTER: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(
        r"[/_-](archives|auth?or|[ck]at|category|kategorie|paged?|schlagwort|seite|tags?|topics?|user)/|\?p=[0-9]+",
    )
});
static NOTCRAWLABLE: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(concat!(
        r"/([ck]onta[ck]t|datenschutzerkl(?:.|%[0-9a-f]{2}){1,2}rung|login|impressum|imprint)(\.[a-z]{3,4})?/?$|/login\?|",
        r"/(javascript:|mailto:|tel\.?:|whatsapp:)"
    ))
});
static INDEX_PAGE_FILTER: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled_i(r"^.{0,5}/(default|home|index)(\.[a-z]{3,5})?/?$"));

static EXTENSION_REGEX: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\.[a-z]{2,5}$"));

/// The extensions of web pages.
const WHITELISTED_EXTENSIONS: &[&str] = &[
    ".adp", ".amp", ".asp", ".aspx", ".cfm", ".cgi", ".do", ".htm", ".html", ".htx", ".jsp", ".mht", ".mhtml", ".php",
    ".php3", ".php4", ".php5", ".phtml", ".pl", ".shtml", ".stm", ".txt", ".xhtml", ".xml",
];

/// The characters an IP address is written with.
fn is_ip_char(ch: char) -> bool {
    ch.is_ascii_digit() || matches!(ch, 'a'..='f' | '.' | ':')
}

/// Whether a URL has the form of one: http, 10 to 499 characters.
pub fn basic_filter(url: &str) -> bool {
    let length = url.chars().count();
    url.starts_with("http") && (10..500).contains(&length)
}

/// A port from 1 to 65535 without a leading zero.
fn valid_port(tail: &str) -> bool {
    !tail.is_empty()
        && !tail.starts_with('0')
        && tail.chars().all(|ch| ch.is_ascii_digit())
        && tail.parse::<u64>().is_ok_and(|port| port < 65536)
}

/// A valid trailing port split off a host; the host alone otherwise.
fn split_valid_port(value: &str) -> (&str, &str) {
    match value.rsplit_once(':') {
        Some((host, port)) if valid_port(port) => (host, port),
        _ => (value, ""),
    }
}

/// Whether a host (with an optional port) is one to keep: a valid name or IP address, no file
/// extension or image marker as its last label.
pub fn domain_filter(domain: &str) -> bool {
    let domain = strip_trailing_dot(domain);
    if domain.chars().count() > 253 {
        return false;
    }
    // a bracketed IPv6 address, with an optional port
    if let Some(inner) = domain.strip_prefix('[') {
        let Some(end) = inner.find(']') else { return false };
        let (host, rest) = (&inner[..end], &inner[end + 1..]);
        if canonical_ip(host).is_none() {
            return false;
        }
        return rest.is_empty() || rest.strip_prefix(':').is_some_and(valid_port);
    }
    // an IP address, possibly with a port
    if domain.chars().all(is_ip_char) {
        if canonical_ip(&domain).is_some() {
            return true;
        }
        let (head, port) = split_valid_port(&domain);
        if !port.is_empty() && canonical_ip(head).is_some() {
            return true;
        }
    }
    // a name that does not match: its punycode form may
    if !VALID_DOMAIN_PORT.is_match(&domain) {
        let (host, port) = split_valid_port(&domain);
        let ascii = if host.is_ascii() {
            host.to_owned()
        } else {
            match idna::domain_to_ascii(host) {
                Ok(ascii) => ascii,
                Err(_) => return false,
            }
        };
        let ascii = if port.is_empty() { ascii } else { format!("{ascii}:{port}") };
        if !VALID_DOMAIN_PORT.is_match(&ascii) {
            return false;
        }
    }
    // a file type as the last label, or an image marker anywhere
    let last = domain
        .rfind('.')
        .map_or_else(|| domain.chars().last().map(String::from).unwrap_or_default(), |dot| domain[dot..].to_owned());
    if FILE_EXTENSION_PATTERN.is_match(&last) || IMAGE_MARKER_PATTERN.is_match(&domain) {
        return false;
    }
    // page extensions as the last label, but for the real top-level domains .do and .pl
    let lowered = domain.to_lowercase();
    match EXTENSION_REGEX.find(&lowered) {
        Some((start, end)) => {
            let extension = &lowered[start..end];
            !WHITELISTED_EXTENSIONS.contains(&extension) || matches!(extension, ".do" | ".pl")
        }
        None => true,
    }
}

/// Whether a path's extension is that of a web page (or there is none).
pub fn extension_filter(urlpath: &str) -> bool {
    let lowered = urlpath.to_lowercase();
    EXTENSION_REGEX.find(&lowered).is_none_or(|(start, end)| WHITELISTED_EXTENSIONS.contains(&&lowered[start..end]))
}

/// Whether the language cues of a URL leave the target language possible: language codes in the
/// path (at most two), in strict mode a language code as the first label of the host.
pub fn lang_filter(url: &str, language: Option<&str>, strict: bool, trailing_slash: bool) -> bool {
    let Some(language) = language else { return true };
    let mut score = 0;
    if PATH_LANG_FILTER.is_match(url) {
        let pattern: &Pattern = if trailing_slash { &ALL_PATH_LANGS } else { &ALL_PATH_LANGS_NO_TRAILING };
        let occurrences: Vec<&str> = pattern
            .captures_all(url)
            .into_iter()
            .filter_map(|groups| groups[1].map(|(start, end)| &url[start..end]))
            .collect();
        if (1..=2).contains(&occurrences.len()) {
            score += occurrences.iter().map(|code| langcodes_score(language, code)).sum::<i32>();
        }
    }
    if strict
        && let Some(groups) = HOST_LANG_FILTER.captures(url)
        && let Some((start, end)) = groups[1]
    {
        score += langcodes_score(language, &url[start..end]);
    }
    score >= 0
}

/// Whether a path is one to crawl: no imprint, contact or login page, no index page unless a query
/// follows.
pub fn path_filter(urlpath: &str, query: &str) -> bool {
    if NOTCRAWLABLE.is_match(urlpath) {
        return false;
    }
    !INDEX_PAGE_FILTER.is_match(urlpath) || !query.is_empty()
}

/// Whether the URL leads to an HTML page holding text: no feed, no part of the site's structure
/// (unless navigation pages are wanted); in strict mode no file, video or adult content.
pub fn type_filter(url: &str, strict: bool, with_nav: bool) -> bool {
    let path_only = url.split('?').next().unwrap_or("").split('#').next().unwrap_or("");
    let feed = (url.contains("feed") || url.contains("rss") || url.contains("_archive.html"))
        && FEED_FILTER.is_match(path_only);
    let structure = (SITE_STRUCTURE.is_match(url) || (url.ends_with('/') && SITE_DATES.is_match(url)))
        && (!with_nav || !is_navigation_page(url));
    let unwanted = strict && (FILE_TYPE.is_match(url) || ADULT_AND_VIDEOS.is_match(url));
    !(feed || structure || unwanted)
}

/// Whether the URL leads to a navigation or overview page (`/page/1`, a category) rather than
/// content.
pub fn is_navigation_page(url: &str) -> bool {
    NAVIGATION_FILTER.is_match(url)
}

/// Whether the URL may lead to the deep web or pages not usable when crawling (login, contact,
/// imprint, links to scripts or mail).
pub fn is_not_crawlable(url: &str) -> bool {
    NOTCRAWLABLE.is_match(url)
}
