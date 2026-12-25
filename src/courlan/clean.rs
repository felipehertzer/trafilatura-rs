//! URLs trimmed, cleaned and put in one form.

use std::sync::LazyLock;

use super::settings::{ALLOWED_PARAMS, LANG_PARAMS, target_langs};
use crate::pattern::Pattern;
use crate::urls::{
    PART_SAFE, Parts, TRACKERS, canonical_ip, form_decode, form_encode, is_valid_url, normalize_path, percent_encode,
    split_markup_url, split_port, strip_trailing_dot, unicode_host,
};

/// A URL refused by the cleaning (a query naming another language).
#[derive(Debug, PartialEq, Eq)]
pub struct Refused;

static PROTOCOLS: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"https?://"));
static SELECTION: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r#"^(https?://[^">&? ]+?)(?:https?://)"#));
static MIDDLE_URL: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"^https?://.+?(https?://.+?)(?:https?://|$)"));
static REMAINING_MARKUP: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"</?[a-z]{0,4}?>|\{.+?\}"));
static TRAILING_AMP: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"/&$"));
static TRAILING_PARTS: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r#"^(.*?)[<>"\s]"#));

/// The part of the input that is one URL: no spaces, markup, escaped ampersands, a second URL glued
/// to it (but on web.archive.org), what follows a quote or angle bracket; no trailing slash after
/// a bare host or an embedded URL.
pub fn scrub_url(url: &str) -> String {
    let joined: String = url.split(crate::utils::py_isspace).collect();
    let mut url = joined.trim_matches(|ch: char| ch < ' ').to_owned();
    if url.starts_with("<![CDATA[") {
        url = url.replace("<![CDATA[", "").replace("]]>", "");
    }
    url = REMAINING_MARKUP.replace_all(&url, "").into_owned();
    url = TRAILING_AMP.replace_all(&url.replace("&amp;", "&"), "").into_owned();
    if PROTOCOLS.find_all(&url).len() > 1 && !url.contains("web.archive.org") {
        let first = |pattern: &Pattern, url: &str| {
            pattern.captures(url).and_then(|groups| groups[1].map(|(start, end)| url[start..end].to_owned()))
        };
        match first(&SELECTION, &url).filter(|found| is_valid_url(found)) {
            Some(found) => url = found,
            None => {
                if let Some(found) = first(&MIDDLE_URL, &url).filter(|found| is_valid_url(found)) {
                    url = found;
                }
            }
        }
    }
    if let Some(groups) = TRAILING_PARTS.captures(&url)
        && let Some((start, end)) = groups[1]
    {
        url = url[start..end].to_owned();
    }
    if url.matches('/').count() == 3 || url.matches("://").count() > 1 {
        url = url.trim_end_matches('/').to_owned();
    }
    url
}

/// The query without the elements to drop, its keys sorted, keys and values encoded alike: in
/// strict mode only the parameters known to matter, else everything but trackers; refused when a
/// language parameter names another language than the target.
pub fn clean_query(query: &str, strict: bool, language: Option<&str>) -> Result<String, Refused> {
    if query.is_empty() {
        return Ok(String::new());
    }
    let mut keys: Vec<(Vec<u8>, Vec<Vec<u8>>)> = Vec::new();
    for segment in query.split('&').filter(|segment| !segment.is_empty()) {
        let (key, value) = segment.split_once('=').unwrap_or((segment, ""));
        let (key, value) = (form_decode(key), form_decode(value));
        if !value.is_empty() || !segment.contains('=') {
            match keys.iter_mut().find(|(existing, _)| *existing == key) {
                Some((_, values)) => values.push(value),
                None => keys.push((key, vec![value])),
            }
        }
    }
    keys.sort_by(|a, b| String::from_utf8_lossy(&a.0).cmp(&String::from_utf8_lossy(&b.0)));
    let targets = language.and_then(target_langs);
    let mut params = Vec::new();
    for (key, values) in keys {
        let teststr = String::from_utf8_lossy(&key).to_lowercase();
        let is_lang = LANG_PARAMS.contains(&teststr.as_str());
        if strict {
            if !ALLOWED_PARAMS.contains(&teststr.as_str()) && !is_lang {
                continue;
            }
        } else if TRACKERS.is_match(&teststr) {
            continue;
        }
        if let Some(targets) = targets
            && is_lang
            && let Some(lang) = values.iter().find(|value| !value.is_empty())
            && !targets.contains(&String::from_utf8_lossy(lang).as_ref())
        {
            return Err(Refused);
        }
        let key = form_encode(&key);
        params.extend(
            values
                .iter()
                .map(|value| if value.is_empty() { key.clone() } else { format!("{key}={}", form_encode(value)) }),
        );
    }
    Ok(params.join("&"))
}

/// A fragment without trackers, encoded alike.
pub fn normalize_fragment(fragment: &str, language: Option<&str>) -> Result<String, Refused> {
    let mut fragment = fragment.to_owned();
    if fragment.contains('=') {
        if fragment.contains('&') {
            fragment = clean_query(&fragment, false, language)?;
        } else if TRACKERS.is_match(&fragment) {
            fragment.clear();
        }
    }
    Ok(percent_encode(fragment.as_bytes(), PART_SAFE))
}

/// The scheme and network location in one form, and the host with its port (without the user
/// information): small letters, punycode decoded, one form per IPv6 address, no default port.
pub fn normalize_netloc_parts(scheme: &str, netloc: &str) -> (String, String, String) {
    let (userinfo, hostport) = netloc.rsplit_once('@').unwrap_or(("", netloc));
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
    let scheme = scheme.to_lowercase();
    let default_port = match scheme.as_str() {
        "http" => Some("80"),
        "https" => Some("443"),
        _ => None,
    };
    if default_port == Some(port.as_str()) {
        port.clear();
    }
    let hostport = if port.is_empty() { host } else { format!("{host}:{port}") };
    let netloc = if userinfo.is_empty() { hostport.clone() } else { format!("{userinfo}@{hostport}") };
    (scheme, netloc, hostport)
}

/// The URL put together from parts already in one form: no fragment in strict mode, a root path
/// before a query, none alone, trailing slashes dropped when asked.
#[allow(clippy::too_many_arguments)]
pub fn rebuild_url(
    scheme: &str,
    netloc: &str,
    path: &str,
    query: &str,
    fragment: &str,
    strict: bool,
    language: Option<&str>,
    trailing_slash: bool,
) -> Result<String, Refused> {
    let fragment = if strict { String::new() } else { normalize_fragment(fragment, language)? };
    let mut path = path.to_owned();
    if !query.is_empty() && path.is_empty() {
        path = "/".to_owned();
    } else if path == "/" && query.is_empty() && fragment.is_empty() {
        path.clear();
    } else if !trailing_slash && query.is_empty() && path.ends_with('/') {
        path = path.trim_end_matches('/').to_owned();
    }
    Ok(Parts { scheme: scheme.to_owned(), netloc: netloc.to_owned(), path, query: query.to_owned(), fragment }
        .unsplit())
}

/// The URL in one form, with its scheme and network location: scheme and host in small letters, punycode
/// decoded, no default port, the path's slashes single and its characters encoded alike, the query
/// without trackers and sorted.
pub(crate) fn normalized(
    parts: &Parts,
    strict: bool,
    language: Option<&str>,
    trailing_slash: bool,
) -> Result<(String, String, String), Refused> {
    let (scheme, netloc, _) = normalize_netloc_parts(&parts.scheme, &parts.netloc);
    let url = rebuild_url(
        &scheme,
        &netloc,
        &normalize_path(&parts.path),
        &clean_query(&parts.query, strict, language)?,
        &parts.fragment,
        strict,
        language,
        trailing_slash,
    )?;
    Ok((url, scheme, netloc))
}

/// The URL in one form, the scheme with the host (the store's key) and the path.
pub fn normalize_and_split(
    parts: &Parts,
    strict: bool,
    language: Option<&str>,
    trailing_slash: bool,
) -> Result<(String, String, String), Refused> {
    let (url, scheme, netloc) = normalized(parts, strict, language, trailing_slash)?;
    if netloc.is_empty() {
        return Err(Refused);
    }
    let prefix = format!("{scheme}://{netloc}");
    let path = url.get(prefix.len()..).filter(|path| !path.is_empty()).unwrap_or("/").to_owned();
    let host = netloc.rsplit_once('@').map_or(netloc.as_str(), |(_, host)| host);
    Ok((url, format!("{scheme}://{host}"), path))
}

/// A URL in one form (see `normalized`).
pub fn normalize_url(url: &str, strict: bool, language: Option<&str>, trailing_slash: bool) -> Result<String, Refused> {
    normalized(&split_markup_url(url), strict, language, trailing_slash).map(|(url, _, _)| url)
}

/// The URL scrubbed and in one form, or None.
pub fn clean_url(url: &str, language: Option<&str>) -> Option<String> {
    normalize_url(&scrub_url(url), false, language, true).ok()
}

#[cfg(test)]
mod tests;
