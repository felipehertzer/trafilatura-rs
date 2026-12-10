//! A store of URLs by host: each URL once (trailing slash variants included), visited or not; the
//! http and https forms of a host kept as one; URLs drawn for download host by host, each host
//! waiting its turn; the robots.txt rules of each host.
//!
//! Hosts are keyed in one form: small letters, unicode host, no user information or default port,
//! under https when both forms are known. Every method takes the store's lock, so each call is
//! atomic (a series of calls is not). The store keeps its paths as they are (courlan compresses
//! them in its `compressed` mode to save memory; the flag is kept, the paths read alike).

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use super::clean::{normalize_and_split, normalize_netloc_parts};
use super::core::filter_links;
use super::filters::lang_filter;
use super::robots::RobotRules;
use super::urlutils::{get_base_url, slash_variant, swap_scheme};
use crate::urls::{split_markup_url, validate};

/// Where a host stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// URLs are left to visit.
    Open,
    /// Every URL was visited.
    AllVisited,
    /// The host was discarded.
    Busted,
}

#[derive(Clone, Debug)]
struct UrlPath {
    path: String,
    visited: bool,
}

#[derive(Clone, Debug)]
struct DomainEntry {
    count: usize,
    /// Every URL before it was visited.
    cursor: usize,
    rules: Option<RobotRules>,
    state: State,
    /// When a URL was last drawn (seconds since the epoch).
    timestamp: Option<f64>,
    total: usize,
    /// The URLs, as indexes into `paths`.
    urls: VecDeque<usize>,
    paths: Vec<UrlPath>,
    index: HashMap<String, usize>,
}

impl DomainEntry {
    fn new(state: State) -> DomainEntry {
        DomainEntry {
            count: 0,
            cursor: 0,
            rules: None,
            state,
            timestamp: None,
            total: 0,
            urls: VecDeque::new(),
            paths: Vec::new(),
            index: HashMap::new(),
        }
    }

    /// The stored path of a path or its trailing slash variant.
    fn lookup(&self, path: &str) -> Option<usize> {
        self.index.get(path).or_else(|| self.index.get(&slash_variant(path))).copied()
    }

    /// The position of the first unvisited URL from `start` on, or the number of URLs.
    fn first_unvisited(&self, start: usize) -> usize {
        (start..self.urls.len()).find(|&position| !self.paths[self.urls[position]].visited).unwrap_or(self.urls.len())
    }

    /// The new paths added in order (at the front when `left`), how many; a visited input marks
    /// the stored URL visited, never the reverse.
    fn dedup_extend(&mut self, tuples: impl IntoIterator<Item = UrlPath>, left: bool) -> usize {
        let mut new = Vec::new();
        for tuple in tuples {
            match self.lookup(&tuple.path) {
                None => {
                    let id = self.paths.len();
                    self.index.insert(tuple.path.clone(), id);
                    self.paths.push(tuple);
                    new.push(id);
                }
                Some(known) if tuple.visited => self.paths[known].visited = true,
                Some(_) => {}
            }
        }
        if left {
            for id in new.iter().rev() {
                self.urls.push_front(*id);
            }
        } else {
            self.urls.extend(&new);
        }
        new.len()
    }

    fn path_at(&self, position: usize) -> &UrlPath {
        &self.paths[self.urls[position]]
    }
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

/// The store's key of a host or URL: the scheme and host in one form.
fn host_key(domain: &str) -> String {
    let parts = split_markup_url(domain);
    if parts.netloc.is_empty() {
        return domain.to_owned();
    }
    let (scheme, _, hostport) = normalize_netloc_parts(&parts.scheme, &parts.netloc);
    format!("{scheme}://{hostport}")
}

/// A URL and, when it splits, its host key and path parts.
type UrlSplit = (String, Option<(String, String, String)>);

#[derive(Debug)]
struct Inner {
    done: bool,
    /// The hosts in the order first stored.
    order: Vec<String>,
    entries: HashMap<String, DomainEntry>,
    /// Where the next round of downloads starts.
    offset: usize,
}

/// URLs by host, for crawling and downloads.
#[derive(Debug)]
pub struct UrlStore {
    pub compressed: bool,
    pub language: Option<String>,
    pub strict: bool,
    pub trailing_slash: bool,
    inner: Mutex<Inner>,
}

impl Default for UrlStore {
    fn default() -> UrlStore {
        UrlStore::new(false, None, false, true)
    }
}

impl Inner {
    fn find(&self, key: &str) -> Option<String> {
        if self.entries.contains_key(key) {
            return Some(key.to_owned());
        }
        if key.starts_with("http://") || key.starts_with("https://") {
            let twin = swap_scheme(key);
            if self.entries.contains_key(&twin) {
                return Some(twin);
            }
        }
        None
    }

    fn insert(&mut self, key: &str, entry: DomainEntry) {
        if self.entries.insert(key.to_owned(), entry).is_none() {
            self.order.push(key.to_owned());
        }
    }

    fn remove(&mut self, key: &str) -> Option<DomainEntry> {
        let entry = self.entries.remove(key)?;
        self.order.retain(|known| known != key);
        Some(entry)
    }

    fn update(&mut self, key: &str) {
        let entry = self.entries.get_mut(key).expect("a stored host");
        if entry.state == State::Busted {
            return;
        }
        entry.total = entry.urls.len();
        entry.cursor = entry.first_unvisited(entry.cursor);
        if entry.cursor < entry.urls.len() {
            entry.state = State::Open;
            self.done = false;
        } else {
            entry.state = State::AllVisited;
        }
    }

    fn set_done(&mut self) {
        if !self.done && self.entries.values().all(|entry| entry.state != State::Open) {
            self.done = true;
        }
    }

    fn bust(&mut self, key: &str) {
        if let Some(entry) = self.entries.get_mut(key) {
            *entry = DomainEntry::new(State::Busted);
        }
    }

    /// The source host merged into the target one; a discarded twin discards both.
    fn merge_entries(&mut self, target: &str, source: &str) {
        let busted =
            |inner: &Inner, key: &str| inner.entries.get(key).is_some_and(|entry| entry.state == State::Busted);
        if busted(self, target) || busted(self, source) {
            self.bust(target);
            self.bust(source);
            return;
        }
        let src = self.entries.get(source).expect("a stored host").clone();
        let tuples: Vec<UrlPath> = src.urls.iter().map(|id| src.paths[*id].clone()).collect();
        let tgt = self.entries.get_mut(target).expect("a stored host");
        tgt.dedup_extend(tuples, false);
        tgt.count += src.count;
        if tgt.rules.is_none() {
            tgt.rules = src.rules;
        }
        if let Some(stamp) = src.timestamp
            && tgt.timestamp.is_none_or(|own| stamp > own)
        {
            tgt.timestamp = Some(stamp);
        }
        self.update(target);
    }

    /// The host under its https key when it has a twin, the two merged into one.
    fn merge_twin(&mut self, domain: &str) -> String {
        if !(domain.starts_with("http://") || domain.starts_with("https://")) {
            return domain.to_owned();
        }
        let https_key = if domain.starts_with("https://") { domain.to_owned() } else { swap_scheme(domain) };
        let http_key = swap_scheme(&https_key);
        if self.entries.contains_key(&https_key) {
            if self.entries.contains_key(&http_key) {
                self.merge_entries(&https_key, &http_key);
                self.remove(&http_key);
            }
            return https_key;
        }
        if domain == https_key
            && let Some(entry) = self.remove(&http_key)
        {
            self.insert(&https_key, entry);
            return https_key;
        }
        domain.to_owned()
    }

    fn store_urls(&mut self, domain: &str, tuples: Vec<UrlPath>, left: bool) {
        let domain = self.merge_twin(domain);
        if !self.entries.contains_key(&domain) {
            self.insert(&domain, DomainEntry::new(State::Open));
        }
        let entry = self.entries.get_mut(&domain).expect("a stored host");
        if entry.state == State::Busted {
            return;
        }
        let added = entry.dedup_extend(tuples, left);
        if left && added > 0 {
            entry.cursor = 0;
        }
        self.update(&domain);
    }

    /// The URLs not stored (not visited, with `visited`), in input order.
    fn search_urls(&self, splits: &[UrlSplit], visited: bool) -> Vec<String> {
        let mut remaining = Vec::new();
        for (url, split) in splits {
            if let Some((_, key, path)) = split
                && let Some(stored) = self.find(key)
            {
                let entry = &self.entries[&stored];
                if let Some(known) = entry.lookup(path)
                    && (!visited || entry.paths[known].visited)
                {
                    continue;
                }
            }
            remaining.push(url.clone());
        }
        remaining
    }

    fn unvisited(&self, key: &str) -> Vec<String> {
        let entry = &self.entries[key];
        if entry.state != State::Open {
            return Vec::new();
        }
        entry
            .urls
            .iter()
            .map(|id| &entry.paths[*id])
            .filter(|path| !path.visited)
            .map(|path| format!("{key}{}", path.path))
            .collect()
    }

    /// Draw a URL from a host already in stored form, marked visited when asked.
    fn get_url(&mut self, key: &str, as_visited: bool) -> Option<String> {
        let stored = self.find(key)?;
        let domain = self.merge_twin(&stored);
        let entry = self.entries.get_mut(&domain).expect("a stored host");
        if entry.state == State::Open {
            let position = entry.first_unvisited(entry.cursor);
            if position < entry.urls.len() {
                let path = entry.path_at(position).path.clone();
                if as_visited {
                    let id = entry.urls[position];
                    entry.paths[id].visited = true;
                    entry.cursor = position + 1;
                    entry.count += 1;
                    entry.timestamp = Some(now());
                    self.update(&domain);
                }
                return Some(format!("{domain}{path}"));
            }
            entry.state = State::AllVisited;
        }
        self.set_done();
        None
    }

    /// The hosts with their positions, starting after the last host served.
    fn rotated(&self) -> Vec<(usize, String)> {
        let count = self.order.len();
        let start = if count > 0 { self.offset % count } else { 0 };
        self.order[start..]
            .iter()
            .chain(&self.order[..start])
            .cloned()
            .enumerate()
            .map(|(i, key)| (i + start, key))
            .collect()
    }
}

impl UrlStore {
    pub fn new(compressed: bool, language: Option<&str>, strict: bool, trailing_slash: bool) -> UrlStore {
        UrlStore {
            compressed,
            language: language.map(str::to_owned),
            strict,
            trailing_slash,
            inner: Mutex::new(Inner { done: false, order: Vec::new(), entries: HashMap::new(), offset: 0 }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether every host has been visited or discarded.
    pub fn done(&self) -> bool {
        self.lock().done
    }

    /// The URL in one form, the store's key and the path; None for a URL not to store.
    fn split(&self, url: &str) -> Option<(String, String, String)> {
        let parts = validate(url)?;
        normalize_and_split(&parts, self.strict, self.language.as_deref(), self.trailing_slash).ok()
    }

    /// The URLs by host, the ones not to store (or in another language) left out.
    fn buffer_urls(&self, data: &[String], visited: bool) -> Vec<(String, Vec<UrlPath>)> {
        let mut buffered: Vec<(String, Vec<UrlPath>)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for url in data {
            if !seen.insert(url.as_str()) {
                continue;
            }
            let Some((normalized, key, path)) = self.split(url) else { continue };
            if self.language.is_some()
                && !lang_filter(&normalized, self.language.as_deref(), self.strict, self.trailing_slash)
            {
                continue;
            }
            let tuple = UrlPath { path, visited };
            match buffered.iter_mut().find(|(known, _)| *known == key) {
                Some((_, tuples)) => tuples.push(tuple),
                None => buffered.push((key, vec![tuple])),
            }
        }
        buffered
    }

    /// Add URLs (and some at the front), visited or not.
    pub fn add_urls(&self, urls: &[String], appendleft: &[String], visited: bool) {
        let right = self.buffer_urls(urls, visited);
        let left = self.buffer_urls(appendleft, visited);
        let mut inner = self.lock();
        for (host, tuples) in right {
            inner.store_urls(&host, tuples, false);
        }
        for (host, tuples) in left {
            inner.store_urls(&host, tuples, true);
        }
    }

    /// The links of a page worth crawling added, the navigation pages at the front.
    pub fn add_from_html(&self, htmlstring: &str, url: &str, external: bool, lang: Option<&str>, with_nav: bool) {
        let rules = self.get_rules(&get_base_url(url));
        let lang = lang.or(self.language.as_deref());
        let (links, priority) =
            filter_links(htmlstring, Some(url), lang, rules.as_ref(), external, self.strict, with_nav);
        self.add_urls(&links, &priority, false);
    }

    /// Declare hosts void (their twins too).
    pub fn discard(&self, domains: &[String]) {
        let mut inner = self.lock();
        for domain in domains {
            let key = inner.merge_twin(&host_key(domain));
            if !inner.entries.contains_key(&key) {
                inner.insert(&key, DomainEntry::new(State::Open));
            }
            inner.bust(&key);
        }
        inner.set_done();
    }

    /// Empty the store.
    pub fn reset(&self) {
        let mut inner = self.lock();
        inner.entries.clear();
        inner.order.clear();
    }

    pub fn get_known_domains(&self) -> Vec<String> {
        self.lock().order.clone()
    }

    /// The hosts with URLs left to visit.
    pub fn get_unvisited_domains(&self) -> Vec<String> {
        let inner = self.lock();
        inner.order.iter().filter(|key| inner.entries[*key].state == State::Open).cloned().collect()
    }

    /// Whether the host is stored under this very key (no twin, no normalization).
    pub fn holds_domain(&self, domain: &str) -> bool {
        self.lock().entries.contains_key(domain)
    }

    pub fn is_known_domain(&self, domain: &str) -> bool {
        self.lock().find(&host_key(domain)).is_some()
    }

    /// Whether every URL known for the host was visited.
    pub fn is_exhausted_domain(&self, domain: &str) -> bool {
        let inner = self.lock();
        inner.find(&host_key(domain)).is_some_and(|key| inner.entries[&key].state != State::Open)
    }

    pub fn unvisited_websites_number(&self) -> usize {
        self.get_unvisited_domains().len()
    }

    pub fn find_known_urls(&self, domain: &str) -> Vec<String> {
        let inner = self.lock();
        let Some(key) = inner.find(&host_key(domain)) else { return Vec::new() };
        let entry = &inner.entries[&key];
        entry.urls.iter().map(|id| format!("{key}{}", entry.paths[*id].path)).collect()
    }

    pub fn find_unvisited_urls(&self, domain: &str) -> Vec<String> {
        let inner = self.lock();
        inner.find(&host_key(domain)).map(|key| inner.unvisited(&key)).unwrap_or_default()
    }

    /// The URLs not yet stored.
    pub fn filter_unknown_urls(&self, urls: &[String]) -> Vec<String> {
        let splits: Vec<UrlSplit> = urls.iter().map(|url| (url.clone(), self.split(url))).collect();
        self.lock().search_urls(&splits, false)
    }

    /// The URLs not yet visited.
    pub fn filter_unvisited_urls(&self, urls: &[String]) -> Vec<String> {
        let splits: Vec<UrlSplit> = urls.iter().map(|url| (url.clone(), self.split(url))).collect();
        self.lock().search_urls(&splits, true)
    }

    pub fn has_been_visited(&self, url: &str) -> bool {
        self.filter_unvisited_urls(&[url.to_owned()]).is_empty()
    }

    pub fn is_known(&self, url: &str) -> bool {
        self.filter_unknown_urls(&[url.to_owned()]).is_empty()
    }

    /// The host's next URL, marked visited when asked (with the time).
    pub fn get_url(&self, domain: &str, as_visited: bool) -> Option<String> {
        self.lock().get_url(&host_key(domain), as_visited)
    }

    /// URLs to download now: one per host whose last download is older than `time_limit` seconds,
    /// up to `max_urls`, starting after the last host served.
    pub fn get_download_urls(&self, time_limit: f64, max_urls: usize) -> Vec<String> {
        let mut inner = self.lock();
        let mut urls = Vec::new();
        for (position, website) in inner.rotated() {
            let Some(entry) = inner.entries.get(&website) else { continue };
            if entry.state != State::Open {
                continue;
            }
            if entry.timestamp.is_none_or(|stamp| now() - stamp > time_limit)
                && let Some(url) = inner.get_url(&website, true)
            {
                urls.push(url);
                inner.offset = position + 1;
                if urls.len() >= max_urls {
                    break;
                }
            }
        }
        inner.set_done();
        urls
    }

    /// Up to `max_urls` URLs with when to download them (seconds from now), each host waiting
    /// `time_limit` seconds between two of its URLs, starting after the last host served.
    pub fn establish_download_schedule(&self, max_urls: usize, time_limit: f64) -> Vec<(f64, String)> {
        let mut inner = self.lock();
        let potential: Vec<(usize, String)> =
            inner.rotated().into_iter().filter(|(_, domain)| inner.entries[domain].state == State::Open).collect();
        if potential.is_empty() {
            return Vec::new();
        }
        let per_domain = (max_urls / potential.len()).max(1);
        let mut targets: Vec<(f64, String)> = Vec::new();
        for (position, domain) in potential {
            if targets.len() >= max_urls {
                break;
            }
            let domain = inner.merge_twin(&domain);
            let limit = per_domain.min(max_urls - targets.len());
            let entry = inner.entries.get_mut(&domain).expect("a stored host");
            let mut urlpaths = Vec::new();
            let mut position_in = entry.cursor;
            while position_in < entry.urls.len() && urlpaths.len() < limit {
                let id = entry.urls[position_in];
                if !entry.paths[id].visited {
                    entry.paths[id].visited = true;
                    urlpaths.push(entry.paths[id].path.clone());
                    entry.cursor = position_in + 1;
                }
                position_in += 1;
            }
            if !urlpaths.is_empty() {
                inner.offset = position + 1;
            }
            let entry = inner.entries.get_mut(&domain).expect("a stored host");
            let current = now();
            let mut schedule = match entry.timestamp {
                Some(stamp) if current - stamp <= time_limit => {
                    time_limit - ((current - stamp) * 100.0).round() / 100.0
                }
                _ => 0.0,
            };
            for path in &urlpaths {
                targets.push((schedule, format!("{domain}{path}")));
                schedule += time_limit;
            }
            entry.count += urlpaths.len();
            entry.timestamp = Some(current + schedule - time_limit);
            inner.update(&domain);
        }
        inner.set_done();
        targets.sort_by(|a, b| a.0.total_cmp(&b.0));
        targets
    }

    /// Store a host's robots.txt rules.
    pub fn store_rules(&self, website: &str, rules: Option<RobotRules>) {
        let mut inner = self.lock();
        let key = host_key(website);
        let website = match inner.find(&key) {
            Some(stored) => inner.merge_twin(&stored),
            None => key,
        };
        if !inner.entries.contains_key(&website) {
            // rules alone leave nothing to visit
            inner.insert(&website, DomainEntry::new(State::AllVisited));
        }
        inner.entries.get_mut(&website).expect("a stored host").rules = rules;
    }

    /// The host's robots.txt rules, if stored.
    pub fn get_rules(&self, website: &str) -> Option<RobotRules> {
        let inner = self.lock();
        let key = inner.find(&host_key(website))?;
        inner.entries[&key].rules.clone()
    }

    /// The crawl delay the host's robots.txt gives, else `default`.
    pub fn get_crawl_delay(&self, website: &str, default: f64) -> f64 {
        self.get_rules(website).and_then(|rules| rules.crawl_delay("*")).map_or(default, |delay| delay as f64)
    }

    /// How many URLs were drawn from each host.
    pub fn get_all_counts(&self) -> Vec<usize> {
        let inner = self.lock();
        inner.order.iter().map(|key| inner.entries[key].count).collect()
    }

    pub fn total_url_number(&self) -> usize {
        self.lock().entries.values().map(|entry| entry.total).sum()
    }

    /// Whether as many URLs as the threshold were drawn from one of the hosts.
    pub fn download_threshold_reached(&self, threshold: f64) -> bool {
        self.lock().entries.values().any(|entry| entry.count as f64 >= threshold)
    }

    /// Every URL known.
    pub fn dump_urls(&self) -> Vec<String> {
        let inner = self.lock();
        inner
            .order
            .iter()
            .flat_map(|key| {
                let entry = &inner.entries[key];
                entry.urls.iter().map(move |id| format!("{key}{}", entry.paths[*id].path))
            })
            .collect()
    }

    /// Every unvisited URL, one per line (empty when there is none).
    pub fn unvisited_urls_text(&self) -> String {
        let inner = self.lock();
        inner.order.iter().flat_map(|key| inner.unvisited(key)).collect::<Vec<_>>().join("\n")
    }

    pub fn print_unvisited_urls(&self) {
        let text = self.unvisited_urls_text();
        if !text.is_empty() {
            println!("{text}");
        }
    }

    /// Every URL and whether it was visited, tab-separated, one per line.
    pub fn urls_text(&self) -> String {
        let inner = self.lock();
        inner
            .order
            .iter()
            .flat_map(|key| {
                let entry = &inner.entries[key];
                entry.urls.iter().map(move |id| {
                    let path = &entry.paths[*id];
                    format!("{key}{}\t{}", path.path, if path.visited { "True" } else { "False" })
                })
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn print_urls(&self) {
        let text = self.urls_text();
        if !text.is_empty() {
            println!("{text}");
        }
    }

    /// The host's state, if known.
    pub fn state(&self, domain: &str) -> Option<State> {
        let inner = self.lock();
        inner.find(&host_key(domain)).map(|key| inner.entries[&key].state)
    }
}
