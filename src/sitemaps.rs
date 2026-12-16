//! Sitemaps: the links of XML and text sitemaps, and the links of a site found through its
//! sitemaps (listed in robots.txt, or at the usual places).

use std::collections::HashSet;
use std::sync::LazyLock;

use chrono::NaiveDate;
use quick_xml::XmlVersion;
use quick_xml::events::Event;
use quick_xml::reader::Reader;

use crate::config::Config;
use crate::courlan::{clean_url, extract_domain, filter_urls, get_hostinfo, lang_filter};
use crate::deduplication::is_similar_domain;
use crate::downloads::{fetch_url, is_live_page};
use crate::feeds::{FeedParameters, extract_links, has_root};
use crate::htmldate::iso_date;
use crate::pattern::Pattern;
use crate::tree::{Dom, Node};
use crate::utils::safe_relative_url;

/// The most links read from a sitemap.
pub const MAX_LINKS: usize = 1_000_000;
/// The most sitemaps processed.
pub const MAX_SITEMAPS_SEEN: usize = 10_000;
/// The largest sitemap downloaded: sitemaps.org allows 50 MB uncompressed, above MAX_FILE_SIZE.
pub const MAX_SITEMAP_SIZE: usize = 52_428_800;

const SITEMAP_NAMESPACE: &str = "http://www.sitemaps.org/schemas/sitemap/0.9";
const XHTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

static SITEMAP_NAMESPACE_REGEX: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"^https?://(?:www\.)?(?:sitemaps\.org|google\.com)/schemas/sitemap/[\d.]+/?$"));
/// The scheme and a `www.` at the start of a URL.
pub static SCHEME_AND_WWW: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"^https?://(?:www\.)?"));
static WHITELISTED_PLATFORMS: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        r"(?:blogger|blogpost|ghost|hubspot|livejournal|medium|typepad|squarespace|tumblr|weebly|wix|wordpress)\.",
    )
});
/// The byte order mark and the spaces before the XML declaration or root element.
/// A byte order mark, spaces and comments before the XML declaration or the root element.
static LEADING_PROLOG: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"(?s)^(?:[\x{feff}\s]*<!--.*?-->)*[\x{feff}\s]*"));
/// The root of an RSS, Atom or RDF feed.
static FEED_ROOT: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"<(?:rss|(?:\w+:)?RDF|(?:[\w.-]+:)?feed)\b"));
static SITEMAP_FORMAT: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"^.{0,5}<\?xml|<(?:[\w.-]+:)?(?:sitemapindex|sitemap|urlset)\b"));
static DETECT_SITEMAP_LINK: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\.xml(\..{2,4})?$|\.xml[?#]"));
/// Links end before a space, `<`, a double quote or a closing single quote.
static DETECT_LINKS: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r#"https?://[^\s<"]+(?<!')"#));
static HTML_START: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"<!doctype html|<html"));
static SCRUB: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\?.*$|#.*$"));
static POTENTIAL_SITEMAP: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\.xml\b"));

/// Where sitemaps usually are.
const GUESSES: &[&str] = &["sitemap.xml", "sitemap.xml.gz", "sitemap", "sitemap_index.xml", "sitemap_news.xml"];

/// What a sitemap search knows: the site, the sitemaps left, the links found.
pub struct SitemapObject {
    pub base_url: String,
    pub config: Config,
    pub content: String,
    pub current_url: String,
    pub domain: String,
    pub external: bool,
    pub seen: HashSet<String>,
    pub sitemap_urls: Vec<String>,
    pub target_lang: Option<String>,
    pub urls: Vec<String>,
    /// The most links read from one sitemap.
    pub max_links: usize,
    /// Entries last modified before this day are left out.
    pub since: Option<NaiveDate>,
    /// The valid links left out because of their modification date.
    pub skipped: Vec<String>,
}

/// The text without a leading byte order mark, spaces and comments.
fn strip_leading_prolog(content: &str) -> &str {
    match LEADING_PROLOG.find(content) {
        Some((_, end)) => &content[end..],
        None => content,
    }
}

/// An XML document read leniently (unclosed elements closed at the end, end tags not checked):
/// elements named `{namespace}name` (or `name`), their text and tails; the root's namespace
/// declarations apart.
fn read_xml(dom: &mut Dom, text: &str) -> Option<(Node, Vec<String>)> {
    let mut reader = Reader::from_str(text);
    let config = reader.config_mut();
    config.trim_text_start = false;
    config.trim_text_end = false;
    config.check_end_names = false;
    // the namespace declarations in scope: prefix ("" for the default) and namespace
    let mut scopes: Vec<Vec<(String, String)>> = Vec::new();
    let mut stack: Vec<Node> = Vec::new();
    let mut root: Option<(Node, Vec<String>)> = None;
    let mut errors = 0;
    let add_text = |dom: &mut Dom, stack: &[Node], text: &str| {
        let Some(&current) = stack.last() else { return };
        match dom.last_child(current) {
            Some(last) => {
                let joined = format!("{}{text}", dom.tail_or_empty(last));
                dom.set_tail(last, Some(joined));
            }
            None => {
                let joined = format!("{}{text}", dom.text_or_empty(current));
                dom.set_text(current, Some(joined));
            }
        }
    };
    loop {
        let event = match reader.read_event() {
            Ok(event) => event,
            Err(_) => {
                errors += 1;
                if errors > 1000 {
                    break;
                }
                continue;
            }
        };
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(start) | Event::Empty(start) => {
                let qname = start.name().as_ref().to_owned();
                let mut declarations = Vec::new();
                let mut attrs = Vec::new();
                for attribute in start.attributes().flatten() {
                    let key = attribute.key.as_ref().to_owned();
                    let value = attribute
                        .normalized_value(XmlVersion::Implicit1_0)
                        .map_or_else(|_| attribute.value.to_string(), |value| value.into_owned());
                    if key == "xmlns" {
                        declarations.push((String::new(), value.clone()));
                    } else if let Some(prefix) = key.strip_prefix("xmlns:") {
                        declarations.push((prefix.to_owned(), value.clone()));
                    }
                    attrs.push((key, value));
                }
                scopes.push(declarations.clone());
                let (prefix, local) =
                    qname.split_once(':').map_or(("", qname.as_str()), |(prefix, local)| (prefix, local));
                let namespace = scopes
                    .iter()
                    .rev()
                    .flat_map(|scope| scope.iter())
                    .find(|(known, _)| known == prefix)
                    .map(|(_, ns)| ns.clone());
                let tag = match namespace.filter(|ns| !ns.is_empty()) {
                    Some(ns) => format!("{{{ns}}}{local}"),
                    None => qname.clone(),
                };
                let element = dom.element(&tag);
                dom.set_attrs(element, attrs);
                match stack.last() {
                    Some(parent) => dom.append(*parent, element),
                    None if root.is_none() => {
                        root = Some((element, declarations.iter().map(|(_, ns)| ns.clone()).collect()));
                    }
                    None => break,
                }
                if empty {
                    scopes.pop();
                } else {
                    stack.push(element);
                }
            }
            Event::End(_) => {
                if stack.pop().is_some() {
                    scopes.pop();
                }
            }
            Event::Text(content) => add_text(dom, &stack, &content.xml_content(XmlVersion::Implicit1_0)),
            Event::CData(content) => add_text(dom, &stack, &content.xml_content(XmlVersion::Implicit1_0)),
            Event::GeneralRef(reference) => {
                let resolved = if reference.is_char_ref() {
                    reference.resolve_char_ref().ok().flatten().map(String::from)
                } else {
                    match reference.xml_content(XmlVersion::Implicit1_0).as_ref() {
                        "amp" => Some("&".to_owned()),
                        "lt" => Some("<".to_owned()),
                        "gt" => Some(">".to_owned()),
                        "quot" => Some("\"".to_owned()),
                        "apos" => Some("'".to_owned()),
                        _ => None,
                    }
                };
                match resolved {
                    Some(resolved) => add_text(dom, &stack, &resolved),
                    // an entity not resolved stays a node of its own, as in libxml2's tree
                    None => {
                        if let Some(&current) = stack.last() {
                            let entity = dom.element("#entity");
                            dom.append(current, entity);
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    root
}

impl SitemapObject {
    pub fn new(
        base_url: &str,
        domain: &str,
        sitemap_urls: Vec<String>,
        target_lang: Option<&str>,
        external: bool,
        config: Config,
    ) -> SitemapObject {
        SitemapObject {
            base_url: base_url.to_owned(),
            config,
            content: String::new(),
            current_url: String::new(),
            domain: domain.to_owned(),
            external,
            seen: HashSet::new(),
            sitemap_urls,
            target_lang: target_lang.map(str::to_owned),
            urls: Vec::new(),
            max_links: MAX_LINKS,
            since: None,
            skipped: Vec::new(),
        }
    }

    /// Download the current sitemap.
    pub fn fetch(&mut self) {
        self.content = fetch_url(&self.current_url, false, &self.config, None).unwrap_or_default();
        self.seen.insert(self.current_url.clone());
    }

    /// Keep a link that is a sitemap or a page of the site (or of a main platform, or of any
    /// site with `external`), in one form, apart if it is `outdated`; whether it was valid.
    pub fn handle_link(&mut self, link: &str, is_sitemap: Option<bool>, outdated: bool) -> bool {
        if link == self.current_url {
            return false;
        }
        let link = safe_relative_url(&self.base_url, link);
        // filter before cleaning: slash-stripping can hide language markers
        if !lang_filter(&link, self.target_lang.as_deref(), false, true) {
            return false;
        }
        let Some(link) = clean_url(&link, self.target_lang.as_deref()).filter(|link| !link.is_empty()) else {
            return false;
        };
        let Some(newdomain) = extract_domain(&link, None) else { return false };
        if !self.external && !WHITELISTED_PLATFORMS.is_match(&newdomain) && !is_similar_domain(&self.domain, &newdomain)
        {
            return false;
        }
        let is_sitemap = is_sitemap.unwrap_or_else(|| DETECT_SITEMAP_LINK.is_match(&link));
        if outdated {
            self.skipped.push(link);
        } else if is_sitemap {
            self.sitemap_urls.push(link);
        } else {
            self.urls.push(link);
        }
        true
    }

    /// The links of a text sitemap.
    fn extract_text_links(&mut self) {
        let content = self.content.clone();
        for (start, end) in DETECT_LINKS.find_all(&content).into_iter().take(self.max_links) {
            self.handle_link(&content[start..end], None, false);
        }
    }

    /// The location of an entry and its alternates in the target language, best first.
    fn lang_candidates(&self, dom: &Dom, entry: Node, location: &str) -> Vec<String> {
        let Some(lang) = &self.target_lang else { return vec![location.to_owned()] };
        let lang = lang.to_lowercase();
        let mut ranked: [Vec<String>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let link_tag = format!("{{{XHTML_NAMESPACE}}}link");
        for link in dom.children(entry).iter().filter(|child| dom.tag(**child) == link_tag) {
            let hreflang = dom.get_or_empty(*link, "hreflang").trim().to_lowercase().replace('_', "-");
            let href = dom.get_or_empty(*link, "href").trim().to_owned();
            if href.is_empty() {
                continue;
            }
            if hreflang == lang {
                ranked[0].push(href);
            } else if hreflang.starts_with(&format!("{lang}-")) {
                ranked[1].push(href);
            } else if hreflang == "x-default" {
                ranked[2].push(href);
            }
        }
        let mut candidates: Vec<String> = Vec::new();
        for candidate in ranked.into_iter().flatten().chain([location.to_owned()]) {
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
        candidates
    }

    /// Whether the entry was last modified before the `since` day; one without a readable date
    /// is kept. A date or a W3C datetime: its date part is enough.
    fn is_outdated(&self, dom: &Dom, entry: Node, lastmod_tags: &[String]) -> bool {
        let Some(since) = self.since else { return false };
        let Some(lastmod) =
            dom.children(entry).iter().find(|child| lastmod_tags.iter().any(|tag| tag == dom.tag(**child)))
        else {
            return false;
        };
        let text = dom.text_or_empty(*lastmod).trim_matches(crate::utils::py_isspace);
        let day: String = text.chars().take(10).collect();
        iso_date(&day).is_some_and(|day| day < since)
    }

    /// The locations of an XML sitemap (in the sitemap namespace, or without one).
    pub fn extract_sitemap_links(&mut self) {
        let mut dom = Dom::new();
        let Some((root, declared)) = read_xml(&mut dom, &self.content) else { return };
        let mut prefixes: Vec<String> = vec![String::new(), format!("{{{SITEMAP_NAMESPACE}}}")];
        for namespace in declared.iter().filter(|ns| !ns.is_empty() && SITEMAP_NAMESPACE_REGEX.is_match(ns)) {
            let prefix = format!("{{{namespace}}}");
            if !prefixes.contains(&prefix) {
                prefixes.push(prefix);
            }
        }
        let tags = |name: &str| prefixes.iter().map(|prefix| format!("{prefix}{name}")).collect::<Vec<_>>();
        let (sitemap_tags, url_tags, loc_tags) = (tags("sitemap"), tags("url"), tags("loc"));
        let lastmod_tags = tags("lastmod");
        let locations: Vec<Node> = dom
            .iter(root)
            .into_iter()
            .filter(|element| loc_tags.iter().any(|tag| tag == dom.tag(*element)))
            .take(self.max_links)
            .collect();
        for element in locations {
            let location = dom.text_or_empty(element).trim().to_owned();
            if !dom.is_empty(element) || !location.starts_with("http") {
                continue;
            }
            let parent = dom.parent(element);
            let parent_tag = parent.map(|parent| dom.tag(parent).to_owned());
            let is_sitemap = match parent_tag {
                Some(tag) if sitemap_tags.contains(&tag) => Some(true),
                Some(tag) if url_tags.contains(&tag) => Some(false),
                _ => None,
            };
            let (Some(parent), Some(_)) = (parent, is_sitemap) else {
                self.handle_link(&location, is_sitemap, false);
                continue;
            };
            let outdated = self.is_outdated(&dom, parent, &lastmod_tags);
            for candidate in self.lang_candidates(&dom, parent, &location) {
                if self.handle_link(&candidate, is_sitemap, outdated) {
                    break;
                }
            }
        }
    }

    /// The links of the current sitemap, when it looks like one.
    pub fn process(&mut self) {
        self.content = strip_leading_prolog(&self.content).to_owned();
        if !is_plausible_sitemap(&self.current_url, Some(&self.content)) {
            return;
        }
        // robots.txt may list an RSS, Atom or RDF document, which has no <loc>
        if has_root(&self.content, &FEED_ROOT) {
            let params = FeedParameters::new(
                &self.base_url,
                &self.domain,
                &self.current_url,
                self.external,
                self.target_lang.as_deref(),
            );
            for link in extract_links(&self.content, &params) {
                self.handle_link(&link, Some(false), false);
            }
            return;
        }
        if !SITEMAP_FORMAT.is_match(&self.content) {
            self.extract_text_links();
            return;
        }
        self.extract_sitemap_links();
    }
}

/// The day `since` names, an ISO date such as `2026-11-01`, or why it is none.
pub fn parse_since(since: &str) -> Result<NaiveDate, String> {
    iso_date(since).ok_or_else(|| format!("since must be an ISO date such as 2026-11-01: {since:?}"))
}

/// The links of a sitemap given as text, without network requests: sorted, each once (for an
/// index, the sitemaps it lists); with `since`, the entries last modified before that day left
/// out (those without a readable date are kept).
pub fn parse_sitemap(
    content: &str,
    url: &str,
    target_lang: Option<&str>,
    external: bool,
    since: Option<NaiveDate>,
) -> Vec<String> {
    let (domain, baseurl) = get_hostinfo(url);
    let Some(domain) = domain else { return Vec::new() };
    let mut sitemap = SitemapObject::new(&baseurl, &domain, Vec::new(), target_lang, external, Config::default());
    sitemap.since = since;
    sitemap.current_url = url.to_owned();
    sitemap.content = content.to_owned();
    sitemap.process();
    let mut links = sitemap.urls.clone();
    links.extend(sitemap.sitemap_urls.iter().cloned());
    filter_urls(&links, None)
}

/// Whether the URL points to a sitemap itself.
pub fn is_sitemap_url(url: &str) -> bool {
    let path = crate::urls::split(url).map(|parts| parts.path).unwrap_or_default();
    let path = path.trim_end_matches('/');
    [".gz", "sitemap", ".xml", ".txt"].iter().any(|end| path.ends_with(end)) || path.contains("/sitemap/")
}

/// The links starting with the prefix, whatever their scheme and www.
pub fn filter_by_prefix(links: Vec<String>, prefix: Option<&str>) -> Vec<String> {
    match prefix {
        None => links,
        Some(prefix) => {
            links.into_iter().filter(|link| SCHEME_AND_WWW.replace_all(link, "").starts_with(prefix)).collect()
        }
    }
}

/// The links of a site found through its sitemaps: the URL itself when it is one, else the ones
/// robots.txt lists, else the usual places. Sorted, each once; for a page below the home page,
/// the links under it only. With `since`, the entries last modified before that day are left
/// out, child sitemaps too by the dates in the index (which some websites do not update).
pub fn sitemap_search(
    url: &str,
    target_lang: Option<&str>,
    external: bool,
    sleep_time: Option<f64>,
    max_sitemaps: usize,
    config: &Config,
    since: Option<NaiveDate>,
) -> Vec<String> {
    sitemap_search_sized(url, target_lang, external, sleep_time, max_sitemaps, config, MAX_SITEMAP_SIZE, since)
}

/// `sitemap_search` with the largest sitemap downloaded given (the fork's keyword arguments).
#[allow(clippy::too_many_arguments)]
pub fn sitemap_search_sized(
    url: &str,
    target_lang: Option<&str>,
    external: bool,
    sleep_time: Option<f64>,
    max_sitemaps: usize,
    config: &Config,
    max_sitemap_size: usize,
    since: Option<NaiveDate>,
) -> Vec<String> {
    let (domain, baseurl) = get_hostinfo(url);
    let Some(domain) = domain else { return Vec::new() };
    let sleep_time = sleep_time.unwrap_or_else(|| config.get_float("SLEEP_TIME").unwrap_or(5.0));
    if !is_live_page(&baseurl, config) {
        return Vec::new();
    }
    let mut urlfilter = None;
    let sitemapurls = if is_sitemap_url(url) {
        vec![url.to_owned()]
    } else {
        if url.chars().count() > baseurl.chars().count() + 2 {
            urlfilter = Some(url.to_owned());
        }
        Vec::new()
    };
    let mut sitemap_config = config.clone();
    if config.get_int("MAX_FILE_SIZE").unwrap_or(20_000_000) < max_sitemap_size as i64 {
        sitemap_config.set("MAX_FILE_SIZE", &max_sitemap_size.to_string());
    }
    let mut sitemap = SitemapObject::new(&baseurl, &domain, sitemapurls, target_lang, external, sitemap_config);
    sitemap.since = since;
    let prefix = urlfilter.as_ref().map(|filter| SCHEME_AND_WWW.replace_all(filter, "").into_owned());
    let mut guesses: Vec<String> = Vec::new();
    if sitemap.sitemap_urls.is_empty() {
        sitemap.sitemap_urls = find_robots_sitemaps(&baseurl, config);
        if sitemap.sitemap_urls.is_empty() {
            guesses = GUESSES.iter().map(|guess| format!("{baseurl}/{guess}")).collect();
        }
    }
    let mut guesses = guesses.into_iter();
    while sitemap.seen.len() < max_sitemaps {
        if let Some(next) = sitemap.sitemap_urls.pop() {
            sitemap.current_url = next;
        } else {
            let next_guess = guesses.by_ref().find(|guess| !sitemap.seen.contains(guess));
            // entries skipped by date also mean that a sitemap was found
            let found_under_prefix = sitemap.urls.iter().chain(&sitemap.skipped).any(|link| {
                prefix.as_ref().is_none_or(|prefix| SCHEME_AND_WWW.replace_all(link, "").starts_with(prefix.as_str()))
            });
            match next_guess {
                Some(guess) if !found_under_prefix => sitemap.current_url = guess,
                _ => break,
            }
        }
        if !sitemap.seen.is_empty() {
            crate::downloads::pause(sleep_time);
        }
        sitemap.fetch();
        sitemap.process();
        let seen = sitemap.seen.clone();
        sitemap.sitemap_urls.retain(|link| !seen.contains(link));
    }
    let urls = filter_by_prefix(std::mem::take(&mut sitemap.urls), prefix.as_deref());
    filter_urls(&urls, None)
}

/// Whether the text could be the sitemap at the URL: XML, text or a feed listed as a sitemap, no
/// HTML page.
pub fn is_plausible_sitemap(url: &str, contents: Option<&str>) -> bool {
    let Some(contents) = contents else { return false };
    let url = SCRUB.replace_all(url, "");
    let contents = strip_leading_prolog(contents);
    // an RSS, Atom or RDF document is usable even when it has no <urlset>
    if has_root(contents, &FEED_ROOT) {
        return true;
    }
    let beginning: String = contents.chars().take(150).collect();
    !((POTENTIAL_SITEMAP.is_match(&url) && !SITEMAP_FORMAT.is_match(contents)) || HTML_START.is_match(&beginning))
}

/// The sitemaps the site's robots.txt lists.
pub fn find_robots_sitemaps(baseurl: &str, config: &Config) -> Vec<String> {
    let robotstxt = fetch_url(&format!("{baseurl}/robots.txt"), false, config, None);
    extract_robots_sitemaps(robotstxt.as_deref(), baseurl, config)
}

/// The sitemaps a robots.txt lists, made absolute, each once.
pub fn extract_robots_sitemaps(robotstxt: Option<&str>, baseurl: &str, config: &Config) -> Vec<String> {
    let Some(robotstxt) = robotstxt else { return Vec::new() };
    let max_size = config.get_int("MAX_FILE_SIZE").unwrap_or(20_000_000).max(0) as usize;
    if robotstxt.chars().count() > max_size {
        return Vec::new();
    }
    // a leading byte order mark is no space: it would hide a Sitemap line
    let robotstxt = robotstxt.trim_start_matches('\u{feff}');
    let mut candidates: Vec<String> = Vec::new();
    for line in crate::utils::split_lines(robotstxt) {
        let line = line.split('#').next().unwrap_or("").trim_matches(crate::utils::py_isspace);
        if line.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.trim_matches(crate::utils::py_isspace).to_lowercase() == "sitemap"
        {
            let value = value.trim_matches(crate::utils::py_isspace).to_owned();
            if !candidates.contains(&value) {
                candidates.push(value);
            }
        }
    }
    candidates
        .iter()
        .filter(|candidate| !candidate.is_empty())
        .map(|candidate| safe_relative_url(baseurl, candidate))
        .filter(|url| !url.is_empty())
        .collect()
}
