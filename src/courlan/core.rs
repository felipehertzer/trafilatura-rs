//! Links checked and found: a URL put in one form when it is one to keep, the links of a page in
//! document order, and the links worth crawling.

use std::collections::HashSet;
use std::sync::LazyLock;

use super::clean::{clean_query, normalize_netloc_parts, rebuild_url, scrub_url};
use super::filters::{
    basic_filter, domain_filter, extension_filter, is_navigation_page, is_not_crawlable, lang_filter, path_filter,
    type_filter,
};
use super::robots::RobotRules;
use super::settings::BLACKLIST;
use super::urlutils::{compared_host, get_base_url, get_tldinfo, is_known_link};
use crate::pattern::Pattern;
use crate::urls::{fix_relative_urls, normalize_path, validate};

static FIND_LINKS: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"<a\s+[^<>]+?>"));
static HREFLANG: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r#"hreflang=["']?([a-z-]+)"#));
static LINK: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r#"href=["']?([^ ]*?)(["' >])"#));

/// How `check_url` checks a URL.
#[derive(Clone, Copy, Debug)]
pub struct Check<'a> {
    /// Stricter filters: no files, videos or adult sites, only the query parameters known to
    /// matter, no fragment, no blacklisted domain.
    pub strict: bool,
    /// The target language (ISO 639-1).
    pub language: Option<&'a str>,
    /// Keep navigation pages instead of leaving them out.
    pub with_nav: bool,
    /// Keep trailing slashes.
    pub trailing_slash: bool,
}

impl Default for Check<'_> {
    fn default() -> Self {
        Check { strict: false, language: None, with_nav: false, trailing_slash: true }
    }
}

/// The scheme and host in one form, the host's domain label and registrable domain; None for a
/// host not to keep.
fn host_parts(scheme: &str, netloc: &str) -> Option<(String, String, Option<String>, Option<String>)> {
    let (scheme, _, host) = normalize_netloc_parts(scheme, netloc);
    if host.is_empty() || !domain_filter(&host) {
        return None;
    }
    let (label, domain) = get_tldinfo(&format!("{scheme}://{host}"));
    Some((scheme, host, label, domain))
}

/// The URL in one form and its registrable domain, when it is one to keep.
pub fn check_url(url: &str, check: Check<'_>) -> Option<(String, String)> {
    check_url_side(url, check, None, None)
}

/// `check_url`, keeping only the links on one side of the reference's domain label when `external`
/// is given.
fn check_url_side(
    url: &str,
    check: Check<'_>,
    external: Option<bool>,
    ref_label: Option<&str>,
) -> Option<(String, String)> {
    if !basic_filter(url) {
        return None;
    }
    let url = scrub_url(url);
    let parts = validate(&url)?;
    let netloc = parts.netloc.rsplit_once('@').map_or(parts.netloc.as_str(), |(_, host)| host);
    let (scheme, host, label, domain) = host_parts(&parts.scheme, netloc)?;
    if let Some(external) = external
        && external != (compared_host(label.as_deref()).as_deref() != ref_label)
    {
        return None;
    }
    let path = normalize_path(&parts.path);
    if !extension_filter(&path) {
        return None;
    }
    let pre_normalized = url.clone();
    if !type_filter(&url, check.strict, check.with_nav) {
        return None;
    }
    let query = clean_query(&parts.query, check.strict, check.language).ok()?;
    if check.strict && !path_filter(&path, &query) {
        return None;
    }
    let url =
        rebuild_url(&scheme, &host, &path, &query, &parts.fragment, check.strict, check.language, check.trailing_slash)
            .ok()?;
    if url != pre_normalized && !type_filter(&url, check.strict, check.with_nav) {
        return None;
    }
    if check.language.is_some() && !lang_filter(&url, check.language, check.strict, check.trailing_slash) {
        return None;
    }
    let domain = domain.filter(|domain| !domain.is_empty())?;
    if check.strict
        && (label.as_deref().is_some_and(|label| BLACKLIST.contains(&label)) || BLACKLIST.contains(&domain.as_str()))
    {
        return None;
    }
    Some((url, domain))
}

/// How `extract_links` reads a page's links.
#[derive(Clone, Copy, Debug)]
pub struct LinkFilter<'a> {
    /// Links to other sites only (else to the same site only).
    pub external: bool,
    /// Every link, without checks.
    pub no_filter: bool,
    pub language: Option<&'a str>,
    pub strict: bool,
    pub trailing_slash: bool,
    pub with_nav: bool,
    /// The host the links are on one side of (the page's by default).
    pub reference: Option<&'a str>,
}

impl Default for LinkFilter<'_> {
    fn default() -> Self {
        LinkFilter {
            external: false,
            no_filter: false,
            language: None,
            strict: true,
            trailing_slash: true,
            with_nav: false,
            reference: None,
        }
    }
}

/// The links of a page that pass the checks, in document order, each once (variants included):
/// `nofollow` links left out, with a target language the links in another one, relative links
/// made absolute against the page.
pub fn extract_links(pagecontent: &str, url: Option<&str>, filter: LinkFilter<'_>) -> Vec<String> {
    let base_url = get_base_url(url.unwrap_or(""));
    let url = url.map_or_else(|| base_url.clone(), str::to_owned);
    if pagecontent.is_empty() {
        return Vec::new();
    }
    let reference = filter.reference.map_or_else(|| base_url.clone(), str::to_owned);
    let ref_label = if reference.is_empty() { None } else { compared_host(get_tldinfo(&reference).0.as_deref()) };
    let mut candidates: Vec<String> = Vec::new();
    let mut seen_candidates = HashSet::new();
    for (start, end) in FIND_LINKS.find_all(pagecontent) {
        let link = &pagecontent[start..end];
        if link.contains("rel=") && link.contains("nofollow") {
            continue;
        }
        if !filter.no_filter
            && let Some(language) = filter.language
            && link.contains("hreflang")
        {
            let lang = HREFLANG
                .captures(link)
                .and_then(|groups| groups[1].map(|(start, end)| link[start..end].to_lowercase()));
            if !lang.is_some_and(|lang| lang.starts_with(language) || lang == "x-default") {
                continue;
            }
        }
        if let Some(groups) = LINK.captures(link)
            && let Some((start, end)) = groups[1]
        {
            let candidate = link[start..end].to_owned();
            if seen_candidates.insert(candidate.clone()) {
                candidates.push(candidate);
            }
        }
    }
    let check = Check {
        strict: filter.strict,
        language: filter.language,
        with_nav: filter.with_nav,
        trailing_slash: filter.trailing_slash,
    };
    let mut valid: Vec<String> = Vec::new();
    let mut known: HashSet<String> = HashSet::new();
    for candidate in candidates {
        let mut link = candidate;
        if !link.starts_with("http") {
            match fix_relative_urls(&url, &link) {
                Some(fixed) => link = fixed,
                None => continue,
            }
        }
        if !filter.no_filter {
            let side = (!reference.is_empty()).then_some(filter.external);
            match check_url_side(&link, check, side, ref_label.as_deref()) {
                Some((checked, _)) => link = checked,
                None => continue,
            }
        }
        if is_known_link(&link, &|candidate| known.contains(candidate)) {
            continue;
        }
        known.insert(link.clone());
        valid.push(link);
    }
    valid
}

/// The links of a page worth crawling, the navigation pages apart (they come first): the ones
/// the robots rules forbid or that lead nowhere useful left out.
pub fn filter_links(
    htmlstring: &str,
    url: Option<&str>,
    lang: Option<&str>,
    rules: Option<&RobotRules>,
    external: bool,
    strict: bool,
    with_nav: bool,
) -> (Vec<String>, Vec<String>) {
    let filter = LinkFilter { external, language: lang, strict, with_nav, ..LinkFilter::default() };
    let mut links = Vec::new();
    let mut priority = Vec::new();
    for link in extract_links(htmlstring, url, filter) {
        if is_not_crawlable(&link) || rules.is_some_and(|rules| !rules.can_fetch("*", &link)) {
            continue;
        }
        if is_navigation_page(&link) { priority.push(link) } else { links.push(link) }
    }
    (links, priority)
}
