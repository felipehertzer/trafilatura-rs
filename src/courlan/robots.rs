//! robots.txt rules (RFC 9309): which paths an agent may fetch, its crawl delay and request rate,
//! the sitemaps listed.

use std::sync::LazyLock;

use crate::pattern::Pattern;
use crate::urls::{Parts, percent_decode, percent_encode, split};

/// A rule line: a path pattern (`*` for any text, `$` at the end for the end of the path) and
/// whether it allows or forbids.
#[derive(Clone, Debug)]
struct RuleLine {
    /// The pattern's parts between the wildcards.
    parts: Vec<String>,
    wildcard: bool,
    fullmatch: bool,
    path: String,
    allowance: bool,
}

static STARS: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[*]{2,}"));
static DOLLARS: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[$][$*]+"));
static PATH_RUN: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[^*$]+"));
static PATTERN_QUERY_RUN: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[^=&*$]+"));
static QUERY_RUN: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[^=&]+"));

/// A path with its percent escapes in one form.
fn normalize(path: &str) -> String {
    percent_encode(&percent_decode(path), b"/")
}

/// A URL's path and query with their escapes in one form.
fn normalize_uri(path: &str) -> String {
    let (path, query) = path.split_once('?').map_or((path, None), |(path, query)| (path, Some(query)));
    let mut out = normalize(path);
    if let Some(query) = query {
        out.push('?');
        out.push_str(&QUERY_RUN.replace_with(query, |groups| {
            let (start, end) = groups[0].expect("the match");
            normalize(&query[start..end])
        }));
    }
    out
}

/// A rule's pattern with its escapes in one form, the wildcards kept.
fn normalize_pattern(path: &str) -> String {
    let (path, query) = path.split_once('?').map_or((path, None), |(path, query)| (path, Some(query)));
    let mut out = PATH_RUN.replace_with(path, |groups| {
        let (start, end) = groups[0].expect("the match");
        normalize(&path[start..end])
    });
    if let Some(query) = query {
        out.push('?');
        out.push_str(&PATTERN_QUERY_RUN.replace_with(query, |groups| {
            let (start, end) = groups[0].expect("the match");
            normalize(&query[start..end])
        }));
    }
    out
}

impl RuleLine {
    /// None for a pattern with a `$` not at its end.
    fn new(path: &str, allowance: bool) -> Option<RuleLine> {
        let allowance = allowance || path.is_empty();
        let path = STARS.replace_all(path, "*").into_owned();
        let path = DOLLARS.replace_all(&path, "$").into_owned();
        let path = normalize_pattern(&path);
        let fullmatch = path.ends_with('$');
        let path = path.trim_end_matches('$').to_owned();
        if path.contains('$') {
            return None;
        }
        let wildcard = path.contains('*');
        let parts = path.split('*').map(str::to_owned).collect();
        Some(RuleLine { parts, wildcard, fullmatch, path, allowance })
    }

    /// How specific the match with the path is (its length plus one), 0 for none.
    fn applies_to(&self, filename: &str) -> usize {
        if !self.wildcard {
            let matched = if self.fullmatch { filename == self.path } else { filename.starts_with(&self.path) };
            return if matched { self.path.len() + 1 } else { 0 };
        }
        // the first part at the start, each middle part at its first place after the one before,
        // the last part at its last place (at the end for a full match)
        let first = &self.parts[0];
        if !filename.starts_with(first.as_str()) {
            return 0;
        }
        let mut position = first.len();
        let last_index = self.parts.len() - 1;
        for part in &self.parts[1..last_index] {
            match filename[position..].find(part.as_str()) {
                Some(found) => position += found + part.len(),
                None => return 0,
            }
        }
        let last = &self.parts[last_index];
        let rest = &filename[position..];
        let end = if self.fullmatch {
            if !rest.ends_with(last.as_str()) {
                return 0;
            }
            filename.len()
        } else {
            match rest.rfind(last.as_str()) {
                Some(found) => position + found + last.len(),
                None => return 0,
            }
        };
        end + 1
    }
}

/// The rules for a group of agents.
#[derive(Clone, Debug, Default)]
struct Entry {
    useragents: Vec<String>,
    rulelines: Vec<RuleLine>,
    delay: Option<u64>,
    req_rate: Option<(u64, u64)>,
}

impl Entry {
    fn applies_to(&self, useragent: &str) -> bool {
        let useragent = useragent.split('/').next().unwrap_or("").to_lowercase();
        self.useragents.iter().any(|agent| agent != "*" && useragent.contains(&agent.to_lowercase()))
    }

    /// Whether the most specific rule line allows the path (on a tie, an allowing one wins).
    fn allowance(&self, filename: &str) -> bool {
        let mut best = 0;
        let mut allowance = true;
        let mut matched = false;
        for line in &self.rulelines {
            let found = line.applies_to(filename);
            if found > 0 {
                if !matched || found > best {
                    best = found;
                    allowance = line.allowance;
                    matched = true;
                } else if found == best && !allowance {
                    allowance = line.allowance;
                }
            }
        }
        allowance
    }

    fn merged(first: &Entry, second: &Entry) -> Entry {
        Entry {
            useragents: first.useragents.iter().filter(|agent| second.useragents.contains(agent)).cloned().collect(),
            rulelines: first.rulelines.iter().chain(&second.rulelines).cloned().collect(),
            delay: second.delay.or(first.delay),
            req_rate: second.req_rate.or(first.req_rate),
        }
    }
}

/// A site's robots.txt rules.
#[derive(Clone, Debug, Default)]
pub struct RobotRules {
    url: String,
    /// The entries by agent (lower-cased), in the order first seen.
    groups: Vec<(String, Entry)>,
    sitemaps: Vec<String>,
    pub disallow_all: bool,
    pub allow_all: bool,
    /// Whether rules were read: without any, nothing may be fetched.
    checked: bool,
}

impl RobotRules {
    /// Rules for the robots.txt at `url`, none read yet.
    pub fn new(url: &str) -> RobotRules {
        RobotRules { url: url.to_owned(), ..RobotRules::default() }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    fn add_entry(&mut self, entry: Entry) {
        for agent in &entry.useragents {
            let agent = agent.to_lowercase();
            match self.groups.iter_mut().find(|(known, _)| *known == agent) {
                Some((_, existing)) => *existing = Entry::merged(existing, &entry),
                None => self.groups.push((agent, entry.clone())),
            }
        }
    }

    /// Read the lines of a robots.txt.
    pub fn parse(&mut self, text: &str) {
        let mut state = 0;
        let mut entry = Entry::default();
        self.checked = true;
        for line in crate::utils::split_lines(text) {
            let line = line.split('#').next().unwrap_or("").trim_matches(crate::utils::py_isspace);
            if line.is_empty() {
                continue;
            }
            let Some((key, value)) = line.split_once(':') else { continue };
            let key = key.trim_matches(crate::utils::py_isspace).to_lowercase();
            let value = value.trim_matches(crate::utils::py_isspace);
            match key.as_str() {
                "user-agent" => {
                    if state == 2 {
                        self.add_entry(std::mem::take(&mut entry));
                    }
                    entry.useragents.push(value.to_owned());
                    state = 1;
                }
                "disallow" | "allow" => {
                    if state != 0 {
                        state = 2;
                        if let Some(rule) = RuleLine::new(value, key == "allow") {
                            entry.rulelines.push(rule);
                        }
                    }
                }
                "crawl-delay" => {
                    if state != 0 {
                        if !value.is_empty() && value.chars().all(|ch| ch.is_ascii_digit()) {
                            entry.delay = value.parse().ok();
                        }
                        state = 2;
                    }
                }
                "request-rate" => {
                    if state != 0 {
                        let numbers: Vec<&str> = value.split('/').map(str::trim).collect();
                        let decimal = |text: &str| !text.is_empty() && text.chars().all(|ch| ch.is_ascii_digit());
                        if let [requests, seconds] = numbers.as_slice()
                            && decimal(requests)
                            && decimal(seconds)
                            && let (Ok(requests), Ok(seconds)) = (requests.parse(), seconds.parse())
                        {
                            entry.req_rate = Some((requests, seconds));
                        }
                        state = 2;
                    }
                }
                "sitemap" => self.sitemaps.push(value.to_owned()),
                _ => {}
            }
        }
        if state != 0 {
            self.add_entry(entry);
        }
    }

    fn find_entry(&self, useragent: &str) -> Option<&Entry> {
        let lowered = useragent.to_lowercase();
        if let Some((_, entry)) = self.groups.iter().find(|(agent, _)| *agent == lowered) {
            return Some(entry);
        }
        if let Some((_, entry)) = self.groups.iter().find(|(_, entry)| entry.applies_to(useragent)) {
            return Some(entry);
        }
        self.groups.iter().find(|(agent, _)| agent == "*").map(|(_, entry)| entry)
    }

    /// Whether the agent may fetch the URL.
    pub fn can_fetch(&self, useragent: &str, url: &str) -> bool {
        if self.disallow_all {
            return false;
        }
        if self.allow_all {
            return true;
        }
        if !self.checked {
            return false;
        }
        let parts = split(url).unwrap_or_default();
        let target =
            Parts { path: parts.path, query: parts.query, fragment: parts.fragment, ..Parts::default() }.unsplit();
        let mut target = normalize_uri(&target);
        if target.is_empty() {
            target = "/".to_owned();
        }
        if target == "/robots.txt" {
            return true;
        }
        self.find_entry(useragent).is_none_or(|entry| entry.allowance(&target))
    }

    /// The agent's crawl delay in seconds, if the rules give one.
    pub fn crawl_delay(&self, useragent: &str) -> Option<u64> {
        if !self.checked {
            return None;
        }
        self.find_entry(useragent).and_then(|entry| entry.delay)
    }

    /// The agent's request rate (requests, seconds), if the rules give one.
    pub fn request_rate(&self, useragent: &str) -> Option<(u64, u64)> {
        if !self.checked {
            return None;
        }
        self.find_entry(useragent).and_then(|entry| entry.req_rate)
    }

    /// The sitemaps the rules list, or None.
    pub fn site_maps(&self) -> Option<&[String]> {
        (!self.sitemaps.is_empty()).then_some(self.sitemaps.as_slice())
    }
}
