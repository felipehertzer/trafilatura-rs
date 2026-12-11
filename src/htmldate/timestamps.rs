//! Explicit ISO publication timestamps, kept as the page writes them: no time of day or time zone
//! is guessed.

use std::collections::HashSet;
use std::sync::LazyLock;

use serde_json::{Map, Value};

use super::stamp::{Stamp, read_iso};
use crate::pattern::Pattern;
use crate::tree::{Dom, Node};

/// The schema.org types of an article.
const ARTICLE_TYPES: [&str; 13] = [
    "article",
    "newsarticle",
    "blogposting",
    "liveblogposting",
    "backgroundnewsarticle",
    "opinionnewsarticle",
    "reportagenewsarticle",
    "scholarlyarticle",
    "medicalscholarlyarticle",
    "socialmediaposting",
    "analysisnewsarticle",
    "reviewnewsarticle",
    "techarticle",
];

static TRAILING_COMMA: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r",(\s*[}\]])").expect("a valid pattern"));
static TIME_OF_DAY: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[Tt ]\d{2}:\d{2}"));

/// The objects a JSON-LD value holds: itself, and those of its `@graph` and `mainEntity`.
fn nodes(value: &Value) -> Vec<&Map<String, Value>> {
    match value {
        Value::Array(items) => items.iter().flat_map(nodes).collect(),
        Value::Object(object) => {
            let mut found = vec![object];
            for key in ["@graph", "mainEntity"] {
                if let Some(child) = object.get(key) {
                    found.extend(nodes(child));
                }
            }
            found
        }
        _ => Vec::new(),
    }
}

/// JSON-LD as pages write it: raw control characters in strings, and the trailing commas some
/// templates leave.
fn loads_lenient(script: &str) -> Option<Value> {
    crate::baseline::parse_lenient_json(script)
        .or_else(|| crate::baseline::parse_lenient_json(&TRAILING_COMMA.replace_all(script, "$1")))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(object) => !object.is_empty(),
    }
}

/// The address a value names: a non-blank string, or an object's `@id` (else its `url`).
fn identity(value: Option<&Value>) -> Option<&str> {
    let value = match value? {
        Value::Object(object) => object
            .get("@id")
            .filter(|value| truthy(value))
            .or_else(|| object.get("url").filter(|value| truthy(value)))?,
        other => other,
    };
    value.as_str().filter(|text| !text.trim_matches(crate::utils::py_isspace).is_empty())
}

fn is_article(node: &Map<String, Value>) -> bool {
    let kinds = match node.get("@type") {
        None => return false,
        Some(Value::Array(kinds)) => kinds.iter().collect::<Vec<_>>(),
        Some(kind) => vec![kind],
    };
    kinds.into_iter().filter_map(Value::as_str).any(|kind| {
        let name = kind.rsplit_once('/').map_or(kind, |(_, name)| name);
        ARTICLE_TYPES.contains(&crate::utils::casefold(name).as_str())
    })
}

/// The attribute's value on the elements of the tree that pass the test, in document order.
fn values(dom: &Dom, tree: Node, test: impl Fn(Node) -> bool, attribute: &str) -> Vec<String> {
    dom.descendants(tree)
        .into_iter()
        .filter(|element| test(*element))
        .filter_map(|element| dom.get(element, attribute).map(str::to_owned))
        .collect()
}

/// An explicit ISO timestamp for this page within the bounds: the first with an offset, else the
/// first without one, as written. Only the page's own publication (or, without `original`,
/// modification) tags and its article's JSON-LD count: related stories, live-blog updates and dates
/// in the text cannot give the time.
pub(super) fn extract_timestamp(
    dom: &Dom,
    tree: Node,
    url: Option<&str>,
    original: bool,
    min: &Stamp,
    max: &Stamp,
) -> Option<String> {
    let field = if original { "datePublished" } else { "dateModified" };
    let property = if original { "article:published_time" } else { "article:modified_time" };
    let og_property = format!("og:{property}");
    let is = |element: Node, tag: &str| dom.is(element, tag);
    let mut candidates = values(
        dom,
        tree,
        |element| {
            is(element, "meta")
                && (matches!(dom.get(element, "property"), Some(value) if value == property || value == og_property)
                    || dom.get(element, "name") == Some(property))
        },
        "content",
    );
    if original {
        candidates.extend(values(
            dom,
            tree,
            |element| is(element, "meta") && dom.get(element, "name") == Some("parsely-pub-date"),
            "content",
        ));
    }
    candidates.extend(values(
        dom,
        tree,
        |element| {
            is(element, "meta")
                && (dom.get(element, "itemprop") == Some(field) || dom.get(element, "name") == Some(field))
        },
        "content",
    ));
    // Visible microdata may also mark related stories: only a single page-wide value is
    // unambiguous enough to name this article.
    let microdata: HashSet<String> =
        values(dom, tree, |element| !is(element, "meta") && dom.get(element, "itemprop") == Some(field), "content")
            .into_iter()
            .collect();
    if microdata.len() == 1 {
        candidates.extend(microdata);
    }
    candidates.extend(values(
        dom,
        tree,
        |element| is(element, "time") && dom.get(element, "itemprop") == Some(field),
        "datetime",
    ));

    let page_url = url.unwrap_or_default();
    let normalize = |value: &str| {
        let joined = crate::urls::join_link(page_url, value);
        let address = joined.split_once('#').map_or(joined.as_str(), |(address, _)| address);
        address.trim_end_matches('/').to_owned()
    };
    let mut allowed: HashSet<String> = HashSet::new();
    if !page_url.is_empty() {
        allowed.insert(normalize(page_url));
    }
    for href in values(dom, tree, |element| is(element, "link") && dom.get(element, "rel") == Some("canonical"), "href")
    {
        allowed.insert(normalize(&href));
    }
    let scripts: Vec<Value> = dom
        .descendants(tree)
        .into_iter()
        .filter(|element| is(*element, "script") && dom.get(*element, "type") == Some("application/ld+json"))
        .filter_map(|element| dom.text(element).and_then(loads_lenient))
        .collect();
    let (mut matched, mut anonymous) = (Vec::new(), Vec::new());
    for node in scripts.iter().flat_map(nodes).filter(|node| is_article(node)) {
        let named = identity(node.get("url"))
            .or_else(|| identity(node.get("mainEntityOfPage")))
            .or_else(|| identity(node.get("@id")));
        match named {
            Some(address) if allowed.contains(&normalize(address)) => matched.push(node),
            Some(_) => {}
            None => anonymous.push(node),
        }
    }
    let articles = if !matched.is_empty() {
        matched
    } else if anonymous.len() == 1 {
        anonymous
    } else {
        Vec::new()
    };
    candidates.extend(articles.into_iter().filter_map(|node| node.get(field)?.as_str().map(str::to_owned)));

    let (minimum, maximum) = (min.wall.date(), max.wall.date());
    let mut naive = None;
    for value in candidates {
        if !TIME_OF_DAY.is_match(&value) {
            continue;
        }
        let Some(stamp) = read_iso(&value.trim_matches(crate::utils::py_isspace).replace('Z', "+00:00")) else {
            continue;
        };
        if (minimum..=maximum).contains(&stamp.wall.date()) {
            if stamp.offset.is_some() {
                return Some(stamp.isoformat());
            }
            if naive.is_none() {
                naive = Some(stamp.isoformat());
            }
        }
    }
    naive
}
