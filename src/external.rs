//! The comparison with the fallback extractors: readability's article when the main extraction
//! falls short, then the jusText-derived classifier on an unclean or short result.

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::htmlprocessing::{
    convert_tags, prune_related_lists, prune_trailing_calls, prune_unwanted_nodes, tree_cleaning,
};
use crate::justext::{HEADINGS, extract_paragraphs, tidy_spacing};
use crate::main_extractor::handle_image;
use crate::readability;
use crate::settings::{Focus, Options};
use crate::tree::{Dom, Node};
use crate::utils::{char_len, trim};
use crate::xmlout::delete_element;
use crate::xpath::XPath;
use crate::xpaths::OVERALL_DISCARD_XPATH;

static SANITIZED: LazyLock<XPath> = LazyLock::new(|| {
    XPath::compiled(
        ".//aside|.//audio|.//button|.//fencedframe|.//fieldset|.//figure|.//footer|.//iframe|.//input|.//label|.//link|.//nav|.//noindex|.//noscript|.//object|.//option|.//select|.//source|.//svg|.//time",
    )
});

/// jusText replaces a text at most this many times its length.
const JUSTEXT_OVERRIDE_RATIO: usize = 3;
/// Headings and list items readability holds between the own paragraphs, against the own text.
const MISSED_STRUCTURE_RATIO: f64 = 0.5;
const TEI_VALID_TAGS: &[&str] = &[
    "ab", "body", "cell", "code", "del", "div", "graphic", "head", "hi", "item", "lb", "list", "p", "quote", "ref",
    "row", "table",
];

fn spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The character offset of `needle` in `haystack`, as str.find counts.
fn find_chars(haystack: &str, needle: &str) -> Option<usize> {
    haystack.find(needle).map(|byte| haystack[..byte].chars().count())
}

/// The own extraction is substantial and wholly inside readability's, which holds none of the
/// article's headings or lists between its paragraphs: readability only adds page chrome.
fn wraps_own_extraction(
    dom: &Dom,
    body: Node,
    algo_body: Node,
    algo_text: &str,
    len_text: usize,
    options: &Options,
) -> bool {
    if len_text < 4 * options.min_extracted_size {
        return false;
    }
    let paragraphs: Vec<String> = dom
        .iter_tags(body, &["p"])
        .into_iter()
        .map(|p| spaced(&dom.itertext(p).concat()))
        .filter(|p| char_len(p) >= 40)
        .collect();
    if paragraphs.len() < 3 {
        return false;
    }
    let normalized = spaced(algo_text);
    let starts: Vec<Option<usize>> = paragraphs.iter().map(|p| find_chars(&normalized, p)).collect();
    if starts.iter().any(Option::is_none) {
        return false;
    }
    let starts: Vec<usize> = starts.into_iter().flatten().collect();
    let first = *starts.iter().min().expect("paragraphs");
    let last = starts.iter().zip(&paragraphs).map(|(start, p)| start + char_len(p)).max().expect("paragraphs");
    let own = spaced(&dom.itertext(body).join(" "));
    let mut missed = 0;
    for elem in dom.iter_tags(algo_body, &["h1", "h2", "h3", "h4", "h5", "h6", "li"]) {
        let text = spaced(&dom.itertext(elem).concat());
        if !text.is_empty()
            && !own.contains(&text)
            && find_chars(&normalized, &text).is_some_and(|at| first < at && at < last)
        {
            missed += char_len(&text);
        }
    }
    (missed as f64) < MISSED_STRUCTURE_RATIO * len_text as f64
}

static P_TEXT: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(".//p//text()"));

fn prefer_readability(
    dom: &Dom,
    body: Node,
    algo_body: Node,
    algo_text: &str,
    len_text: usize,
    len_algo: usize,
    options: &Options,
) -> bool {
    if len_algo == 0 || len_algo == len_text {
        return false;
    }
    if len_text > 2 * len_algo {
        return false;
    }
    let count = |tag: &str| dom.descendants(body).into_iter().filter(|sub| dom.is(*sub, tag)).count();
    len_text == 0
        || (len_algo > 2 * len_text
            && !algo_text.starts_with('{')
            && !wraps_own_extraction(dom, body, algo_body, algo_text, len_text, options))
        || (len_algo > options.min_extracted_size * 2
            && (P_TEXT.strings(dom, body).is_empty() || count("table") > count("p")))
        || (options.focus == Focus::Recall && len_algo as f64 > 1.5 * len_text as f64 && !algo_text.starts_with('{'))
        || (options.focus == Focus::Recall
            && count("head") == 0
            && !dom.iter_tags(algo_body, &["h2", "h3", "h4"]).is_empty()
            && len_algo > len_text)
}

/// Decide between the own extraction and the fallbacks' (readability on a raw copy of `tree`,
/// jusText on a cleaned one).
pub fn compare_extraction(dom: &mut Dom, tree: Node, body: Node, text: String, options: &Options) -> (Node, String) {
    let mut len_text = char_len(&text);
    if options.focus == Focus::Recall && len_text > options.min_extracted_size * 10 {
        return (body, text);
    }
    let raw = dom.deep_copy(tree);
    if options.focus == Focus::Precision {
        prune_unwanted_nodes(dom, raw, &OVERALL_DISCARD_XPATH, false, 0, false);
    }
    let summary = readability::summary(dom, raw);
    let algo = handed_over(dom, summary);
    let algo_text = trim(&dom.text_content(algo));
    let len_algo = char_len(&algo_text);
    let (mut body, mut text) = (body, text);
    let mut use_readability = prefer_readability(dom, body, algo, &algo_text, len_text, len_algo, options);
    if use_readability {
        body = algo;
        text = algo_text;
        len_text = len_algo;
    }
    let unclean = !SANITIZED.select(dom, body).is_empty();
    if unclean || len_text < options.min_extracted_size {
        let copy = dom.deep_copy(tree);
        let cleaned = tree_cleaning(dom, copy, options);
        let (body2, text2) = justext_rescue(dom, cleaned, options);
        let len_text2 = char_len(&text2);
        let accept = len_text2 > len_text
            || (unclean
                && len_text <= JUSTEXT_OVERRIDE_RATIO * len_text2
                && (!options.images || dom.iter_tags(body, &["graphic"]).is_empty()));
        if !text2.is_empty() && accept {
            body = body2;
            text = text2;
            use_readability = false;
        }
    }
    if use_readability {
        let (cleaned, cleaned_text) = sanitize_tree(dom, body, options);
        return (cleaned, cleaned_text);
    }
    (body, text)
}

/// The block-level elements of HTML 4, by which a fragment's container is a `div` or a `span`.
const BLOCK_TAGS: &[&str] = &[
    "address",
    "blockquote",
    "center",
    "dir",
    "div",
    "dl",
    "fieldset",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "isindex",
    "menu",
    "noframes",
    "noscript",
    "ol",
    "p",
    "pre",
    "table",
    "ul",
];

/// Readability's article as the extraction takes it over: as a fragment of a page, where a lone
/// element (without text around it) is that element, a `<body>` of several parts is a `div`
/// container (a `span` without blocks), and an element with text after it gets such a container.
/// The page's own `<html>`, `<head>` and `<body>` inside the article leave their content in place.
fn handed_over(dom: &mut Dom, article: Node) -> Node {
    if dom.is(article, "html") {
        return article;
    }
    for elem in dom.descendants(article) {
        if matches!(dom.tag(elem), "html" | "head" | "body") {
            dom.drop_tag(elem);
        }
    }
    let is_body = dom.is(article, "body");
    let (lead, elements) = if is_body {
        (dom.text(article).map(str::to_owned), dom.children(article).to_vec())
    } else {
        (None, vec![article])
    };
    let blank = |text: Option<&str>| text.is_none_or(|text| text.trim().is_empty());
    if elements.len() == 1 && blank(lead.as_deref()) && blank(dom.tail(elements[0])) {
        return elements[0];
    }
    let container = if is_body {
        article
    } else {
        let wrapper = dom.element("body");
        dom.append(wrapper, article);
        wrapper
    };
    let block = dom.iter(container).into_iter().any(|elem| BLOCK_TAGS.contains(&dom.tag(elem)));
    dom.set_tag(container, if block { "div" } else { "span" });
    container
}

/// The fallback's output blocks: paragraphs, headings, quotes, code and list items.
fn blocks(dom: &Dom, body: Node) -> Vec<Node> {
    let mut found = Vec::new();
    for elem in dom.children(body) {
        if dom.is(*elem, "list") {
            found.extend(dom.children(*elem).iter().copied());
        } else {
            found.push(*elem);
        }
    }
    found
}

/// The jusText-derived classifier's blocks in a new body, markup converted as the options say.
pub fn try_justext(dom: &mut Dom, tree: Node, options: &Options) -> Node {
    let body = dom.element("body");
    let mut current: Option<(Node, usize)> = None;
    for (_, kind, list_id, block) in extract_paragraphs(dom, tree) {
        if matches!(kind.as_str(), "ol" | "ul") {
            let list = match current {
                Some((list, id)) if id == list_id => list,
                _ => {
                    let list = dom.sub_element(body, "list");
                    dom.set(list, "rend", &kind);
                    current = Some((list, list_id));
                    list
                }
            };
            dom.set_tag(block, "item");
            dom.append(list, block);
            continue;
        }
        current = None;
        if HEADINGS.contains(&kind.as_str()) {
            dom.set_tag(block, "head");
            dom.set(block, "rend", &kind);
        } else {
            dom.set_tag(block, &kind);
        }
        dom.append(body, block);
    }
    convert_markup(dom, body, options);
    for elem in blocks(dom, body) {
        if !dom.is(elem, "code") {
            tidy_spacing(dom, elem);
        }
    }
    body
}

/// The jusText fallback: its body, and the plain text of its blocks.
pub fn justext_rescue(dom: &mut Dom, tree: Node, options: &Options) -> (Node, String) {
    let body = try_justext(dom, tree, options);
    let texts: Vec<String> = blocks(dom, body).into_iter().map(|block| dom.itertext(block).concat()).collect();
    (body, trim(&texts.join(" ")))
}

/// Readability's output cleaned and converted as the main extraction's is.
fn sanitize_tree(dom: &mut Dom, tree: Node, options: &Options) -> (Node, String) {
    let cleaned = tree_cleaning(dom, tree, options);
    prune_related_lists(dom, cleaned);
    prune_trailing_calls(dom, cleaned, options.url.as_deref(), options.min_extracted_size);
    let cleaned = convert_markup(dom, cleaned, options);
    let text = trim(&dom.itertext(cleaned).join(" "));
    (cleaned, text)
}

/// Convert HTML markup to the output's as the options say; other tags are stripped.
pub fn convert_markup(dom: &mut Dom, tree: Node, options: &Options) -> Node {
    let links = options.links;
    dom.strip_tags(tree, |tag| tag == "span" || (!links && tag == "a"));
    let tree = convert_tags(dom, tree, options, options.url.as_deref());
    for elem in dom.iter_tags(tree, &["graphic"]) {
        match handle_image(dom, elem, Some(options)) {
            None => delete_element(dom, elem, true),
            Some(image) => {
                let attrs = dom.attrs(image).to_vec();
                dom.set_attrs(elem, attrs);
            }
        }
    }
    let mut seen: HashSet<Option<Node>> = HashSet::new();
    for row in dom.iter_tags(tree, &["tr"]) {
        let parent = dom.parent(row);
        if !seen.contains(&parent) && dom.children(row).iter().any(|cell| dom.is(*cell, "th")) {
            seen.insert(parent);
            for cell in dom.children(row).to_vec() {
                if dom.is(cell, "th") {
                    dom.set(cell, "role", "head");
                }
            }
        }
    }
    for elem in dom.iter_tags(tree, &["td", "th", "tr"]) {
        let tag = if dom.is(elem, "tr") { "row" } else { "cell" };
        dom.set_tag(elem, tag);
    }
    dom.strip_tags(tree, |tag| !TEI_VALID_TAGS.contains(&tag));
    tree
}

#[cfg(test)]
mod tests;
