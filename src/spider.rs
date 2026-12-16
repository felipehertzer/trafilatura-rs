//! Website navigation and focused crawling: the start page (its redirects and meta refresh),
//! robots.txt rules, the links worth visiting, the crawl frontier in a URL store shared by the
//! crawls.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, RwLock};

use crate::config::Config;
use crate::courlan::{
    LinkFilter, RobotRules, UrlStore, extract_links, get_base_url, is_navigation_page, is_not_crawlable,
};
use crate::decoding::decode_file;
use crate::downloads::{URL_BLACKLIST, USER_AGENT, fetch_response, fetch_url, pause};
use crate::htmlprocessing::prune_unwanted_nodes;
use crate::parse::load_html;
use crate::pattern::Pattern;
use crate::tree::Dom;
use crate::urls::{join, split};
use crate::xpath::XPath;

pub const ROBOTS_TXT_URL: &str = "/robots.txt";
pub const MAX_SEEN_URLS: usize = 10;
pub const MAX_KNOWN_URLS: usize = 100_000;

/// The delay and the optional URL of a meta refresh, e.g. "0; url=/new": the separator is `;` or
/// `,`, the `url=` prefix optional.
static REFRESH_CONTENT: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"^[^;,]*[;,]\s*(?:url\s*=\s*)?(.*)"));
static META_OUTSIDE_NOSCRIPT: LazyLock<XPath> = LazyLock::new(|| XPath::compiled("//meta[not(ancestor::noscript)]"));

static URL_STORE: LazyLock<RwLock<Arc<UrlStore>>> = LazyLock::new(|| RwLock::new(Arc::new(new_store())));

fn new_store() -> UrlStore {
    UrlStore::new(false, None, false, true)
}

/// The URL store the crawls share.
pub fn url_store() -> Arc<UrlStore> {
    URL_STORE.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
}

/// Make `store` the one the crawls share; the one it replaces comes back.
pub fn replace_url_store(store: UrlStore) -> Arc<UrlStore> {
    std::mem::replace(&mut *URL_STORE.write().unwrap_or_else(|poisoned| poisoned.into_inner()), Arc::new(store))
}

/// How a crawl goes: its limits, where it resumes, what it targets and leaves out.
#[derive(Clone, Debug)]
pub struct CrawlOptions {
    /// The most pages visited.
    pub max_seen_urls: usize,
    /// The crawl stops once more pages than this are known.
    pub max_known_urls: usize,
    /// The frontier of an earlier crawl, to resume it.
    pub todo: Vec<String>,
    /// The pages an earlier crawl knew.
    pub known_links: Vec<String>,
    /// The target language (links and, when it can be detected, pages).
    pub lang: Option<String>,
    pub config: Config,
    /// robots.txt rules given; without them the site's are downloaded.
    pub rules: Option<RobotRules>,
    /// XPath expressions of the parts of the pages whose links are left out.
    pub prune_xpath: Vec<String>,
    /// URLs never visited, compared without protocol and trailing slashes.
    pub blacklist: Vec<String>,
}

impl Default for CrawlOptions {
    fn default() -> Self {
        CrawlOptions {
            max_seen_urls: MAX_SEEN_URLS,
            max_known_urls: MAX_KNOWN_URLS,
            todo: Vec::new(),
            known_links: Vec::new(),
            lang: None,
            config: Config::default(),
            rules: None,
            prune_xpath: Vec::new(),
            blacklist: Vec::new(),
        }
    }
}

/// What a focused crawl knows as it goes.
#[derive(Debug)]
pub struct CrawlParameters {
    pub start: String,
    /// The site crawled (scheme and host).
    pub base: String,
    /// The directory of the start page: only pages under it are crawled.
    pub reference: String,
    pub lang: Option<String>,
    pub config: Config,
    pub rules: Option<RobotRules>,
    /// Pages fetched.
    pub i: usize,
    /// Pages known on the site.
    pub known_num: usize,
    /// Whether pages are left to visit.
    pub is_on: bool,
    pub prune_xpath: Vec<XPath>,
    pub blacklist: HashSet<String>,
}

impl CrawlParameters {
    /// The parameters of a crawl from `start`; the site's robots.txt is downloaded unless rules
    /// are given. An error for a start URL without a site, or an XPath expression not valid.
    pub fn new(start: &str, options: &CrawlOptions) -> Result<CrawlParameters, String> {
        let base = get_base_url(start);
        if base.is_empty() {
            return Err(format!("cannot start crawl: {start}"));
        }
        let path = split(start).map(|parts| parts.path).unwrap_or_default();
        let reference = format!("{base}{}", path.rsplit_once('/').map_or(path.as_str(), |(directory, _)| directory));
        let prune_xpath = options.prune_xpath.iter().map(|source| XPath::new(source)).collect::<Result<Vec<_>, _>>()?;
        let rules = match &options.rules {
            Some(rules) => Some(rules.clone()),
            None => get_rules(&base, &options.config),
        };
        Ok(CrawlParameters {
            start: start.to_owned(),
            base,
            reference,
            lang: options.lang.clone(),
            config: options.config.clone(),
            rules,
            i: 0,
            known_num: 0,
            is_on: true,
            prune_xpath,
            blacklist: options
                .blacklist
                .iter()
                .map(|entry| URL_BLACKLIST.replace_all(entry, "").into_owned())
                .collect(),
        })
    }

    /// Whether the link has the crawl's scheme and host and is in its directory (query and
    /// fragment aside).
    fn is_within_reference(&self, link: &str) -> bool {
        let (Some(candidate), Some(reference)) = (split(link), split(&self.reference)) else { return false };
        candidate.scheme.to_lowercase() == reference.scheme.to_lowercase()
            && candidate.netloc.to_lowercase() == reference.netloc.to_lowercase()
            && (candidate.path == reference.path || candidate.path.starts_with(&format!("{}/", reference.path)))
    }

    /// Whether pages are left to visit, and how many are known, after the store changed.
    pub fn update_metadata(&mut self, store: &UrlStore) {
        self.is_on = store.holds_domain(&self.base) && !store.is_exhausted_domain(&self.base);
        self.known_num = store.find_known_urls(&self.base).len();
    }

    /// The URLs of a frontier the crawl can visit.
    pub fn filter_list(&self, todo: &[String]) -> Vec<String> {
        todo.iter().filter(|url| **url != self.start && self.is_within_reference(url)).cloned().collect()
    }

    /// Whether robots.txt allows the link, it is in the crawl's directory, may be crawled and is
    /// not blacklisted.
    pub fn is_valid_link(&self, link: &str) -> bool {
        can_fetch(self.rules.as_ref(), link, &self.config)
            && self.is_within_reference(link)
            && !is_not_crawlable(link)
            && !self.blacklist.contains(URL_BLACKLIST.replace_all(link, "").as_ref())
    }
}

/// The page and its URL after a meta refresh, if any (the page itself when there is none to
/// follow, when it refreshes to itself or robots.txt disallows the target); None when the target
/// cannot be fetched.
pub fn refresh_detection(
    htmlstring: &str,
    homepage: &str,
    config: &Config,
    rules: Option<&RobotRules>,
    crawl_delay: f64,
) -> Option<(String, String)> {
    let unchanged = Some((htmlstring.to_owned(), homepage.to_owned()));
    if !htmlstring.to_lowercase().contains("refresh") {
        return unchanged;
    }
    let mut dom = Dom::new();
    let Some(tree) = load_html(&mut dom, htmlstring) else { return unchanged };
    // a meta refresh inside <noscript> is left aside
    let content = META_OUTSIDE_NOSCRIPT
        .select(&dom, tree)
        .into_iter()
        .find(|meta| dom.get_or_empty(*meta, "http-equiv").to_lowercase() == "refresh")
        .map(|meta| dom.get_or_empty(meta, "content").to_owned())
        .unwrap_or_default();
    let target = REFRESH_CONTENT
        .captures(&content)
        .and_then(|groups| groups[1])
        .map(|(start, end)| {
            content[start..end]
                .trim_matches(crate::utils::py_isspace)
                .trim_matches(['\'', '"'])
                .trim_matches(crate::utils::py_isspace)
                .to_owned()
        })
        .unwrap_or_default();
    if target.is_empty() || target.to_lowercase().starts_with("javascript:") {
        return unchanged;
    }
    // a relative URL goes from the page
    let target = join(homepage, &target);
    // a refresh to the page itself would fetch it a second time
    if target.trim_end_matches('/') == homepage.trim_end_matches('/')
        || is_disallowed_by_robots(rules, homepage, &target, config)
    {
        return unchanged;
    }
    // wait as between two requests, then take the target and its final URL
    pause(crawl_delay);
    let response = fetch_response(&target, false, false, config)
        .filter(|response| !response.data.is_empty() && response.status == 200)?;
    if is_disallowed_by_robots(rules, homepage, &response.url, config) {
        return unchanged;
    }
    Some((decode_file(&response.data, None), response.url))
}

/// The start page after its redirects and meta refresh: its HTML, its URL and its site; None when
/// it cannot be fetched or robots.txt disallows where it leads.
pub fn probe_alternative_homepage(
    homepage: &str,
    config: &Config,
    rules: Option<&RobotRules>,
    crawl_delay: f64,
) -> Option<(String, String, String)> {
    let response = fetch_response(homepage, false, false, config)
        .filter(|response| !response.data.is_empty() && response.status == 200)?;
    let mut homepage = homepage.to_owned();
    if response.url != homepage {
        if is_disallowed_by_robots(rules, &homepage, &response.url, config) {
            return None;
        }
        homepage.clone_from(&response.url);
    }
    let htmlstring = decode_file(&response.data, None);
    let (htmlstring, homepage) = refresh_detection(&htmlstring, &homepage, config, rules, crawl_delay)?;
    let base = get_base_url(&homepage);
    Some((htmlstring, homepage, base))
}

/// Whether a redirect only goes from http to https and/or adds or drops a leading `www.`.
pub fn is_same_site(base_url: &str, new_base_url: &str) -> bool {
    let (base_url, new_base_url) = (base_url.to_lowercase(), new_base_url.to_lowercase());
    let (scheme, host) = base_url.split_once("://").unwrap_or((base_url.as_str(), ""));
    let (new_scheme, new_host) = new_base_url.split_once("://").unwrap_or((new_base_url.as_str(), ""));
    host.strip_prefix("www.").unwrap_or(host) == new_host.strip_prefix("www.").unwrap_or(new_host)
        && (scheme == new_scheme || (scheme, new_scheme) == ("http", "https"))
}

/// The configured user agents, one a line, or the default one.
fn user_agents(config: &Config) -> Vec<String> {
    let agents: Vec<String> = config
        .get_or_empty("USER_AGENTS")
        .lines()
        .map(|agent| agent.trim_matches(crate::utils::py_isspace))
        .filter(|agent| !agent.is_empty())
        .map(str::to_owned)
        .collect();
    if agents.is_empty() { vec![USER_AGENT.to_owned()] } else { agents }
}

/// Whether robots.txt allows the URL for every configured user agent.
fn can_fetch(rules: Option<&RobotRules>, url: &str, config: &Config) -> bool {
    rules.is_none_or(|rules| user_agents(config).iter().all(|agent| rules.can_fetch(agent, url)))
}

/// Whether robots.txt disallows a URL of the reference's site for a configured user agent (the
/// rules do not look at the host).
pub fn is_disallowed_by_robots(rules: Option<&RobotRules>, reference: &str, url: &str, config: &Config) -> bool {
    rules.is_some_and(|rules| {
        is_same_site(&get_base_url(reference), &get_base_url(url)) && !can_fetch(Some(rules), url, config)
    })
}

/// The rules of a robots.txt.
pub fn parse_robots(robots_url: &str, data: &str) -> RobotRules {
    let mut rules = RobotRules::new(robots_url);
    rules.parse(data);
    rules
}

/// The site's robots.txt rules, if it can be downloaded.
pub fn get_rules(base_url: &str, config: &Config) -> Option<RobotRules> {
    let robots_url = format!("{base_url}{ROBOTS_TXT_URL}");
    let data = fetch_url(&robots_url, false, config, None)?;
    (!data.is_empty()).then(|| parse_robots(&robots_url, &data))
}

/// Whether the text of the page (by the baseline extraction) is in the target language; true when
/// the language cannot be checked.
pub fn is_target_language(htmlstring: &str, language: Option<&str>) -> bool {
    #[cfg(feature = "langid")]
    if let Some(language) = language.filter(|language| !htmlstring.is_empty() && !language.is_empty())
        && crate::utils::detectable_languages().unwrap_or_default().iter().any(|known| known == language)
    {
        let (_, _, text, _) = crate::baseline::baseline(htmlstring);
        return crate::langid::classify(&text).0 == language;
    }
    #[cfg(not(feature = "langid"))]
    let _ = (htmlstring, language);
    true
}

/// Whether navigation pages are left in the queue.
pub fn is_still_navigation(todo: &[String]) -> bool {
    todo.iter().any(|url| is_navigation_page(url))
}

/// Store the page's links the crawl can visit, navigation pages first, when the page is in the
/// target language; the parts the prune expressions select are left out.
pub fn process_links(htmlstring: &str, params: &CrawlParameters, url: Option<&str>) {
    if !is_target_language(htmlstring, params.lang.as_deref()) {
        return;
    }
    let mut htmlstring = htmlstring.to_owned();
    if !htmlstring.is_empty() && !params.prune_xpath.is_empty() {
        let mut dom = Dom::new();
        if let Some(tree) = load_html(&mut dom, &htmlstring) {
            let tree = prune_unwanted_nodes(&mut dom, tree, &params.prune_xpath, false, 0, false);
            htmlstring = dom.to_xml(tree);
        }
    }
    let page = url.filter(|url| !url.is_empty()).unwrap_or(&params.base);
    let filter = LinkFilter {
        external: false,
        language: params.lang.as_deref(),
        with_nav: true,
        strict: false,
        ..LinkFilter::default()
    };
    let (mut links, mut priority) = (Vec::new(), Vec::new());
    for link in extract_links(&htmlstring, Some(page), filter) {
        let link = link.split('#').next().unwrap_or("").to_owned();
        if !params.is_valid_link(&link) {
            continue;
        }
        if is_navigation_page(&link) {
            priority.push(link);
        } else {
            links.push(link);
        }
    }
    url_store().add_urls(&links, &priority, false);
}

/// Record the URL of a response and, for a page of the crawl's site, store its links.
pub fn process_response(response: Option<&crate::downloads::Response>, params: &CrawlParameters) {
    let Some(response) = response.filter(|response| !response.data.is_empty()) else { return };
    url_store().add_urls(std::slice::from_ref(&response.url), &[], true);
    if response.status != 200 {
        return;
    }
    let final_base = get_base_url(&response.url);
    if !is_same_site(&params.base, &final_base)
        || is_disallowed_by_robots(params.rules.as_ref(), &params.base, &response.url, &params.config)
    {
        return;
    }
    let url = if final_base == params.base { response.url.as_str() } else { params.base.as_str() };
    process_links(&decode_file(&response.data, None), params, Some(url));
}

/// The wait between two requests: robots.txt's longest crawl delay for the configured user agents,
/// else the configured one.
pub fn get_crawl_delay(params: &CrawlParameters) -> f64 {
    if let Some(rules) = &params.rules {
        let delays: Vec<f64> = user_agents(&params.config)
            .iter()
            .filter_map(|agent| rules.crawl_delay(agent))
            .map(|delay| delay as f64)
            .collect();
        if let Some(longest) = delays.into_iter().reduce(f64::max) {
            return longest;
        }
    }
    params.config.get_float("SLEEP_TIME").unwrap_or(5.0)
}

/// Start a crawl: its parameters, the known pages and frontier in the store, and the start page
/// visited unless a frontier is given.
pub fn init_crawl(start: &str, options: &CrawlOptions) -> Result<CrawlParameters, String> {
    let store = url_store();
    let todo = &options.todo;
    // resumed after a redirect within the site (http to https): the frontier has the redirected
    // site, which the start URL takes so that the frontier is kept
    let mut start = start.to_owned();
    if let Some(first) = todo.first() {
        let (base, todo_base) = (get_base_url(&start), get_base_url(first));
        if !todo_base.is_empty() && todo_base != base && is_same_site(&base, &todo_base) {
            start = start.replacen(&base, &todo_base, 1);
        }
    }
    let mut params = CrawlParameters::new(&start, options)?;
    // known pages count as visited, except those still in the frontier
    let pending: HashSet<&String> = todo.iter().collect();
    let known: Vec<String> = options.known_links.iter().filter(|url| !pending.contains(url)).cloned().collect();
    store.add_urls(&known, &[], true);
    store.add_urls(&params.filter_list(todo), &[], false);
    store.store_rules(&params.base, params.rules.clone());
    // robots.txt was just requested
    if options.rules.is_none() {
        pause(get_crawl_delay(&params));
    }
    if todo.is_empty() {
        store.add_urls(std::slice::from_ref(&params.start), &[], false);
        crawl_page(&mut params, true);
    } else {
        params.update_metadata(&store);
    }
    Ok(params)
}

/// Visit the next page of the site and store its links; the start page is probed for redirects.
pub fn crawl_page(params: &mut CrawlParameters, initial: bool) {
    let store = url_store();
    let url = store.get_url(&params.base, true);
    let Some(url) = url.filter(|url| can_fetch(params.rules.as_ref(), url, &params.config)) else {
        params.update_metadata(&store);
        return;
    };
    if initial {
        // the start page counts only when it could be fetched
        let delay = get_crawl_delay(params);
        if let Some((htmlstring, homepage, new_base)) =
            probe_alternative_homepage(&url, &params.config, params.rules.as_ref(), delay)
            && !htmlstring.is_empty()
            && !homepage.is_empty()
            && !new_base.is_empty()
        {
            params.i += 1;
            store.add_urls(std::slice::from_ref(&homepage), &[], true);
            // follow the site's move from http to https and between the bare host and www
            if is_same_site(&params.base, &new_base) {
                params.reference = params.reference.replacen(&params.base, &new_base, 1);
                params.base = new_base;
                store.store_rules(&params.base, params.rules.clone());
                process_links(&htmlstring, params, Some(&homepage));
            }
        }
    } else {
        params.i += 1;
        let response = fetch_response(&url, false, false, &params.config);
        process_response(response.as_ref(), params);
    }
    params.update_metadata(&store);
}

/// Crawl a website from `homepage` (best its home page) for the pages worth visiting, waiting
/// between requests: the pages left to visit (none once the site is exhausted) and the pages
/// known. An error for a start URL without a site, or a prune expression not valid.
pub fn focused_crawler(homepage: &str, options: &CrawlOptions) -> Result<(Vec<String>, Vec<String>), String> {
    let mut params = init_crawl(homepage, options)?;
    let sleep_time = get_crawl_delay(&params);
    let mut fetched = 0;
    // visit pages until a limit is reached, waiting after each page fetched
    while params.is_on && params.i < options.max_seen_urls && params.known_num < options.max_known_urls {
        if params.i > fetched {
            pause(sleep_time);
            fetched = params.i;
        }
        crawl_page(&mut params, false);
    }
    let store = url_store();
    Ok((unique(store.find_unvisited_urls(&params.base)), unique(store.find_known_urls(&params.base))))
}

fn unique(urls: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    urls.into_iter().filter(|url| seen.insert(url.clone())).collect()
}
