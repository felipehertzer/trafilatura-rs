//! Feeds: the links of Atom, RSS and JSON feeds, the feeds a web page advertises, and the links of
//! a site found through its feeds (or Google News).

use std::sync::LazyLock;

use crate::config::Config;
use crate::courlan::{Check, check_url, clean_url, filter_urls, get_hostinfo};
use crate::deduplication::is_similar_domain;
use crate::downloads::fetch_url;
use crate::parse::load_html;
use crate::pattern::Pattern;
use crate::tree::Dom;
use crate::urls::is_valid_url;
use crate::utils::{document_base_url, safe_relative_url};
use crate::xmlout::unescape_html;

/// The most links read from a feed.
pub const MAX_LINKS: usize = 1_000_000;
/// The most candidate feeds fetched from a web page.
pub const MAX_FEEDS_CHECKED: usize = 1000;

/// The media types of feeds (standard and common ones).
const FEED_TYPES: &[&str] = &[
    "application/atom",
    "application/atom+xml",
    "application/feed+json",
    "application/json",
    "application/rdf",
    "application/rdf+xml",
    "application/rss",
    "application/rss+xml",
    "application/x.atom+xml",
    "application/x-atom+xml",
    "application/xml",
    "text/atom",
    "text/atom+xml",
    "text/plain",
    "text/rdf",
    "text/rdf+xml",
    "text/rss",
    "text/rss+xml",
    "text/xml",
];

static FEED_OPENING: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"^<(feed|rss|\?xml)"));
static CHAR_REF: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"&#?\w+;"));
static RSS_ROOT: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"<(?:rss|(?:\w+:)?RDF)\b"));
static FEED_ITEM: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"<(?:[\w.-]+:)?(?:item|entry)\b"));
static LINK_ATTRS: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r#"<link\s+(?:[^>"']|"[^"]*"|'[^']*')*["']?/?>"#));
static LINK_ATTRIBUTES: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r#"(?s)\s([\w:-]+)\s*=\s*(["'])(.*?)\2"#));
static LINK_ELEMENTS: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"(?s)<link>(?:\s*)(?:<!\[CDATA\[)?(.+?)(?:\]\]>)?(?:\s*)</link>"));
/// No comment feed, no WordPress REST API.
static BLACKLIST: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\bcomments\b|/wp-json/|[?&]rest_route="));
static LINK_VALIDATION: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(concat!(
        r"\.(?:atom|rdf|rss|xml)$|",
        r"\b(?:atom|rss)\b|",
        r"\?type=100$|",
        r"feeds/posts/default/?$|",
        r"\?feed=(?:atom|rdf|rss|rss2)|",
        r"feed$"
    ))
});

/// What a feed is read with.
#[derive(Clone, Debug)]
pub struct FeedParameters {
    /// The URL relative links are resolved against.
    pub base: String,
    pub domain: String,
    /// Links to other sites too.
    pub ext: bool,
    pub lang: Option<String>,
    /// The page the feed was found from (its own link left out).
    pub reference: String,
}

impl FeedParameters {
    pub fn new(base: &str, domain: &str, reference: &str, external: bool, target_lang: Option<&str>) -> FeedParameters {
        FeedParameters {
            base: base.to_owned(),
            domain: domain.to_owned(),
            ext: external,
            lang: target_lang.map(str::to_owned),
            reference: reference.to_owned(),
        }
    }
}

/// Whether the text could be a feed.
pub fn is_potential_feed(feed_string: &str) -> bool {
    if FEED_OPENING.is_match(feed_string) || has_rss_root(feed_string) {
        return true;
    }
    let beginning: String = feed_string.chars().take(100).collect();
    beginning.contains("<rss") || beginning.contains("<feed")
}

/// Whether the root element, after the XML declaration, comments and doctype, is an RSS one.
pub fn has_rss_root(feed_string: &str) -> bool {
    has_root(feed_string, &RSS_ROOT)
}

/// Whether the root element, after the XML declaration, comments and doctype, is one `root`
/// matches.
pub fn has_root(feed_string: &str, root: &Pattern) -> bool {
    let mut position = 0;
    loop {
        let rest = &feed_string[position..];
        let skipped =
            rest.len() - rest.trim_start_matches(|ch: char| crate::utils::py_isspace(ch) || ch == '\u{feff}').len();
        position += skipped;
        let rest = &feed_string[position..];
        if !(rest.starts_with("<?") || rest.starts_with("<!")) {
            return root
                .captures_from(feed_string, position)
                .is_some_and(|groups| groups[0].is_some_and(|(start, _)| start == position));
        }
        let closing = if rest.starts_with("<!--") { "-->" } else { ">" };
        let Some(end) = rest.find(closing) else { return false };
        position += end + closing.len();
    }
}

/// Every match of a pattern from `start` on, up to `limit`.
fn matches_from(pattern: &Pattern, text: &str, start: usize, limit: usize) -> Vec<Vec<Option<(usize, usize)>>> {
    let mut found = Vec::new();
    let mut position = start;
    while found.len() < limit && position <= text.len() {
        let Some(groups) = pattern.captures_from(text, position) else { break };
        let (match_start, match_end) = groups[0].expect("the match");
        position = if match_end > match_start {
            match_end
        } else {
            match_end + text[match_end..].chars().next().map_or(1, char::len_utf8)
        };
        found.push(groups);
    }
    found
}

/// The links of the feed that lead to web pages, in one form: the site's own (unless external
/// ones are wanted), feed proxies kept as they are.
pub fn handle_link_list(linklist: &[String], params: &FeedParameters) -> Vec<String> {
    let mut sorted: Vec<&String> = linklist.iter().collect();
    sorted.sort();
    sorted.dedup();
    let mut output = Vec::new();
    for item in sorted {
        let link = safe_relative_url(&params.base, item);
        match check_url(&link, Check { language: params.lang.as_deref(), ..Check::default() }) {
            Some((checked, domain)) => {
                if params.ext || link.contains("feed") || is_similar_domain(&params.domain, &domain) {
                    output.push(checked);
                }
            }
            None => {
                if item.contains("feedburner") || item.contains("feedproxy") {
                    output.push(item.clone());
                }
            }
        }
    }
    output
}

/// The links of a feed (Atom, RSS, JSON feed), the feed's own links left out.
pub fn find_links(feed_string: &str, params: &FeedParameters) -> Vec<String> {
    let _ = params;
    if !is_potential_feed(feed_string) {
        if feed_string.starts_with('{') {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(feed_string) else { return Vec::new() };
            let Some(items) = value.get("items") else { return Vec::new() };
            let Some(items) = items.as_array() else { return Vec::new() };
            return items
                .iter()
                .filter_map(|item| item.as_object())
                .filter_map(|item| {
                    ["url", "id"]
                        .iter()
                        .find_map(|key| item.get(*key).and_then(|value| value.as_str()).filter(|text| !text.is_empty()))
                })
                .map(str::to_owned)
                .collect();
        }
        return Vec::new();
    }
    let start = FEED_ITEM.find(feed_string).map_or(0, |(start, _)| start);
    let link_elements = |text: &str| -> Vec<String> {
        matches_from(&LINK_ELEMENTS, text, start, MAX_LINKS)
            .into_iter()
            .filter_map(|groups| groups[1].map(|(s, e)| text[s..e].trim().to_owned()))
            .collect()
    };
    // RSS first when the root says so: the HTML of its items can hold <link .../> tags
    if feed_string.contains("<link>") && has_rss_root(feed_string) {
        return link_elements(feed_string);
    }
    // Atom
    if LINK_ATTRS.is_match(feed_string) {
        let mut links = Vec::new();
        for groups in matches_from(&LINK_ATTRS, feed_string, start, MAX_LINKS) {
            let (s, e) = groups[0].expect("the match");
            let tag = &feed_string[s..e];
            let mut attributes: Vec<(String, String)> = Vec::new();
            for attribute in LINK_ATTRIBUTES.captures_all(tag) {
                let (Some(name), Some(value)) = (attribute[1], attribute[3]) else { continue };
                let name = tag[name.0..name.1].to_owned();
                let value = tag[value.0..value.1].to_owned();
                match attributes.iter_mut().find(|(known, _)| *known == name) {
                    Some((_, existing)) => *existing = value,
                    None => attributes.push((name, value)),
                }
            }
            let get = |name: &str| attributes.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str());
            let rel = get("rel").unwrap_or("").trim().to_lowercase();
            if let Some(href) = get("href").filter(|href| !href.is_empty())
                && matches!(rel.as_str(), "" | "alternate" | "related")
                && !get("type").unwrap_or("").contains("atom+xml")
            {
                links.push(href.to_owned());
            }
        }
        return links;
    }
    // RSS
    if feed_string.contains("<link>") {
        return link_elements(feed_string);
    }
    Vec::new()
}

/// The links of a feed that lead to web pages, in one form, each once (see `handle_link_list`).
pub fn extract_links(feed_string: &str, params: &FeedParameters) -> Vec<String> {
    if feed_string.is_empty() {
        return Vec::new();
    }
    let feed_links: Vec<String> = find_links(feed_string.trim(), params)
        .iter()
        .map(|link| {
            CHAR_REF.replace_with(link, |groups| {
                let (s, e) = groups[0].expect("the match");
                unescape_html(&link[s..e])
            })
        })
        .collect();
    handle_link_list(&feed_links, params)
        .into_iter()
        .filter(|link| *link != params.reference && link.matches('/').count() > 2)
        .collect()
}

/// The feeds a web page advertises (`<link rel="alternate">` with a feed type, else links that
/// look like feeds), made absolute and in one form.
pub fn determine_feed(htmlstring: &str, params: &FeedParameters) -> Vec<String> {
    let mut dom = Dom::new();
    let Some(tree) = load_html(&mut dom, htmlstring) else { return Vec::new() };
    let root = dom.root(tree);
    let elements = dom.iter(root);
    let mut feed_urls: Vec<String> = elements
        .iter()
        .filter(|element| dom.is(**element, "link") && dom.has(**element, "rel") && dom.has(**element, "href"))
        .filter(|element| {
            let rel = dom.get_or_empty(**element, "rel").to_lowercase();
            let kind = dom.get_or_empty(**element, "type").split(';').next().unwrap_or("").trim().to_lowercase();
            rel.split_whitespace().any(|word| word == "alternate")
                && (FEED_TYPES.contains(&kind.as_str())
                    || LINK_VALIDATION.is_match(dom.get_or_empty(**element, "href")))
        })
        .map(|element| dom.get_or_empty(*element, "href").to_owned())
        .collect();
    if feed_urls.is_empty() {
        feed_urls = elements
            .iter()
            .filter(|element| dom.is(**element, "a") && dom.has(**element, "href"))
            .map(|element| dom.get_or_empty(*element, "href").to_owned())
            .filter(|href| LINK_VALIDATION.is_match(href))
            .collect();
    }
    let base_url = document_base_url(&dom, tree, Some(&params.base)).unwrap_or_else(|| params.base.clone());
    let mut seen = std::collections::HashSet::new();
    let mut output = Vec::new();
    for link in feed_urls {
        if !seen.insert(link.clone()) {
            continue;
        }
        let link = safe_relative_url(&base_url, &link);
        if let Some(link) = clean_url(&link, None)
            && !link.is_empty()
            && link != params.reference
            && is_valid_url(&link)
            && !BLACKLIST.is_match(&link)
        {
            output.push(link);
        }
    }
    output
}

/// The site's links Google News knows (when a language is given).
pub fn probe_gnews(params: &FeedParameters, urlfilter: Option<&str>, config: &Config) -> Vec<String> {
    let Some(lang) = &params.lang else { return Vec::new() };
    let url = format!("https://news.google.com/rss/search?q=site:{}&hl={lang}&scoring=n&num=100", params.domain);
    match fetch_url(&url, false, config, None) {
        Some(downloaded) => filter_urls(&extract_links(&downloaded, params), urlfilter),
        None => Vec::new(),
    }
}

/// The links of a site found through a feed: the URL as a feed, else the feeds the page
/// advertises, else (for a URL that cannot be downloaded) the home page, else Google News.
/// Sorted, each once; for a page below the home page, the links under it only.
pub fn find_feed_urls(
    url: &str,
    target_lang: Option<&str>,
    external: bool,
    sleep_time: Option<f64>,
    config: &Config,
) -> Vec<String> {
    let (domain, baseurl) = get_hostinfo(url);
    let Some(domain) = domain else { return Vec::new() };
    let sleep_time = sleep_time.unwrap_or_else(|| config.get_float("SLEEP_TIME").unwrap_or(5.0));
    let params = FeedParameters::new(url, &domain, url, external, target_lang);
    let mut urlfilter = None;
    match fetch_url(url, false, config, None) {
        Some(downloaded) => {
            let mut feed_links = extract_links(&downloaded, &params);
            if feed_links.is_empty() {
                for (i, feed) in determine_feed(&downloaded, &params).into_iter().take(MAX_FEEDS_CHECKED).enumerate() {
                    if i > 0 {
                        crate::downloads::pause(sleep_time);
                    }
                    if let Some(feed_string) = fetch_url(&feed, false, config, None).filter(|text| !text.is_empty()) {
                        let feed_params = FeedParameters::new(&feed, &domain, url, external, target_lang);
                        feed_links.extend(extract_links(&feed_string, &feed_params));
                    }
                }
                if url.chars().count() > baseurl.chars().count() + 2 {
                    urlfilter = Some(url.to_owned());
                }
            }
            if !feed_links.is_empty() {
                return filter_urls(&feed_links, urlfilter.as_deref());
            }
        }
        None => {
            if url.trim_matches('/') != baseurl {
                crate::downloads::pause(sleep_time);
                return find_feed_urls(&baseurl, target_lang, external, Some(sleep_time), config);
            }
        }
    }
    probe_gnews(&params, urlfilter.as_deref(), config)
}
