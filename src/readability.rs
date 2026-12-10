//! The readability fallback (arc90's readability, as the fork keeps it): candidates scored by
//! their paragraphs, the best one with its related siblings, then cleaned up.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::pattern::Pattern;
use crate::tree::{Dom, Node};
use crate::utils::{char_len, trim};

static DOT_SPACE: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\.(?: |$)"));

fn tag_score(tag: &str) -> f64 {
    match tag {
        "div" | "article" => 5.0,
        "pre" | "td" | "blockquote" => 3.0,
        "address" | "ol" | "ul" | "dl" | "dd" | "dt" | "li" | "form" | "aside" => -3.0,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "th" | "header" | "footer" | "nav" => -5.0,
        _ => 0.0,
    }
}

const TEXT_CLEAN_ELEMS: &[&str] = &["p", "img", "li", "a", "embed", "input"];

static UNLIKELY_CANDIDATES: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        "combx|comment|community|disqus|extra|foot|header|menu|remark|rss|shoutbox|sidebar|sponsor|ad-break|agegate|pagination|pager|popup|tweet|twitter",
    )
});
static OK_MAYBE_CANDIDATE: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled("and|article|body|column|content|main|shadow"));
static POSITIVE: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i("article|body|content|entry|hentry|main|page|pagination|post|text|blog|story")
});
static NEGATIVE: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(
        "button|combx|comment|com-|contact|figure|foot|footer|footnote|form|input|masthead|media|meta|outbrain|promo|related|scroll|shoutbox|sidebar|sponsor|shopping|tags|tool|widget",
    )
});
static VIDEO: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"https?://(?:www\.)?(?:youtube|vimeo)\.com"));

/// Block tags that keep a div from becoming a paragraph (anchors are inline).
const DIV_TO_P_PREFIXES: &[&str] =
    &["address", "article", "aside", "audio", "blockquote", "dl", "div", "img", "ol", "p", "table", "ul"];
const FRAME_TAGS: &[&str] = &["body", "html"];
const LIST_TAGS: &[&str] = &["ol", "ul"];

fn text_length(dom: &Dom, elem: Node) -> usize {
    char_len(&trim(&dom.text_content(elem)))
}

fn attribute_weight(attribute: &str) -> f64 {
    (if NEGATIVE.is_match(attribute) { -25.0 } else { 0.0 }) + (if POSITIVE.is_match(attribute) { 25.0 } else { 0.0 })
}

fn class_weight(dom: &Dom, elem: Node) -> f64 {
    ["class", "id"]
        .iter()
        .filter_map(|attr| dom.get(elem, attr).filter(|value| !value.is_empty()))
        .map(attribute_weight)
        .sum()
}

fn link_density(dom: &Dom, elem: Node) -> f64 {
    let total = text_length(dom, elem).max(1);
    let links: usize =
        dom.descendants(elem).into_iter().filter(|link| dom.is(*link, "a")).map(|link| text_length(dom, link)).sum();
    links as f64 / total as f64
}

/// The candidates in the order they were first scored, with their scores.
/// The scored candidates, in the order they were scored.
#[derive(Default)]
pub struct Candidates {
    pub order: Vec<Node>,
    pub scores: HashMap<Node, f64>,
}

impl Candidates {
    /// Whether no element was scored.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}

const MIN_TEXT_LENGTH: usize = 25;

pub fn remove_unlikely_candidates(dom: &mut Dom, root: Node) {
    let mut verdicts: HashMap<String, bool> = HashMap::new();
    for elem in dom.descendants(root) {
        if dom.parent(elem).is_none() || !dom.contains(root, elem) {
            continue;
        }
        let attrs: Vec<&str> =
            ["class", "id"].iter().filter_map(|attr| dom.get(elem, attr).filter(|value| !value.is_empty())).collect();
        let attrs = attrs.join(" ");
        if char_len(&attrs) < 2 || FRAME_TAGS.contains(&dom.tag(elem)) {
            continue;
        }
        let unlikely = *verdicts.entry(attrs.clone()).or_insert_with(|| {
            let low = attrs.to_lowercase();
            UNLIKELY_CANDIDATES.is_match(&low) && !OK_MAYBE_CANDIDATE.is_match(&low)
        });
        if unlikely {
            dom.drop_tree(elem);
        }
    }
}

static LOOSE_TEXT: LazyLock<crate::xpath::XPath> =
    LazyLock::new(|| crate::xpath::XPath::compiled("text()[normalize-space()]"));

pub fn transform_misused_divs(dom: &mut Dom, root: Node) {
    let divs: Vec<Node> = dom.descendants(root).into_iter().filter(|elem| dom.is(*elem, "div")).collect();
    for elem in divs {
        let has_block = dom
            .descendants(elem)
            .into_iter()
            .any(|sub| DIV_TO_P_PREFIXES.iter().any(|prefix| dom.tag(sub).starts_with(prefix)));
        let has_link = dom.descendants(elem).into_iter().any(|sub| dom.is(sub, "a"));
        if !has_block && (!has_link || !LOOSE_TEXT.strings(dom, elem).is_empty()) {
            dom.set_tag(elem, "p");
        }
    }
    let divs: Vec<Node> = dom.descendants(root).into_iter().filter(|elem| dom.is(*elem, "div")).collect();
    for elem in divs {
        if let Some(text) = dom.text(elem).filter(|text| !text.trim().is_empty()).map(str::to_owned) {
            let paragraph = dom.element("p");
            dom.set_text(paragraph, Some(text));
            dom.set_text(elem, None);
            dom.insert(elem, 0, paragraph);
        }
        let children = dom.children(elem).to_vec();
        for (position, child) in children.into_iter().enumerate().rev() {
            if let Some(tail) = dom.tail(child).filter(|tail| !tail.trim().is_empty()).map(str::to_owned) {
                let paragraph = dom.element("p");
                dom.set_text(paragraph, Some(tail));
                dom.set_tail(child, None);
                dom.insert(elem, position + 1, paragraph);
            }
            if dom.is(child, "br") {
                dom.drop_tree(child);
            }
        }
    }
}

pub fn score_paragraphs(dom: &Dom, root: Node) -> Candidates {
    let mut candidates = Candidates { order: Vec::new(), scores: HashMap::new() };
    for elem in dom.iter_tags(root, &["p", "pre", "td"]) {
        let Some(parent) = dom.parent(elem) else { continue };
        let grand_parent = dom.parent(parent);
        let text = trim(&dom.text_content(elem));
        let length = char_len(&text);
        if length < MIN_TEXT_LENGTH {
            continue;
        }
        for node in [Some(parent), grand_parent].into_iter().flatten() {
            if let std::collections::hash_map::Entry::Vacant(slot) = candidates.scores.entry(node) {
                slot.insert(class_weight(dom, node) + tag_score(&dom.tag(node).to_lowercase()));
                candidates.order.push(node);
            }
        }
        let score = 1.0 + text.split(',').count() as f64 + (length as f64 / 100.0).min(3.0);
        *candidates.scores.get_mut(&parent).expect("scored") += score;
        if let Some(grand_parent) = grand_parent {
            *candidates.scores.get_mut(&grand_parent).expect("scored") += score / 2.0;
        }
    }
    for node in candidates.order.clone() {
        let density = link_density(dom, node);
        *candidates.scores.get_mut(&node).expect("scored") *= 1.0 - density;
    }
    candidates
}

fn get_article(dom: &mut Dom, candidates: &Candidates, best: Node) -> Node {
    let threshold = (candidates.scores[&best] * 0.2).max(10.0);
    let output = dom.element("div");
    let siblings = match dom.parent(best) {
        Some(parent) => dom.children(parent).to_vec(),
        None => vec![best],
    };
    for sibling in siblings {
        let mut append = sibling == best || candidates.scores.get(&sibling).is_some_and(|score| *score >= threshold);
        if !append && dom.is(sibling, "p") {
            let density = link_density(dom, sibling);
            let content = dom.text_or_empty(sibling);
            let length = char_len(content);
            append = (length > 80 && density < 0.25) || (length <= 80 && density == 0.0 && DOT_SPACE.is_match(content));
        }
        if append {
            dom.append(output, sibling);
        }
    }
    output
}

pub fn sanitize(dom: &mut Dom, node: Node, candidates: &Candidates) -> Node {
    for header in dom.iter_tags(node, &["h1", "h2", "h3", "h4", "h5", "h6"]) {
        if class_weight(dom, header) < 0.0 || link_density(dom, header) > 0.33 {
            dom.drop_tree(header);
        }
    }
    for elem in dom.iter_tags(node, &["form", "textarea"]) {
        dom.drop_tree(elem);
    }
    for elem in dom.iter_tags(node, &["iframe"]) {
        if dom.get(elem, "src").is_some_and(|src| VIDEO.is_match(src)) {
            dom.set_text(elem, Some("VIDEO".to_owned()));
        } else {
            dom.drop_tree(elem);
        }
    }
    let cleaned = dom.iter_tags(node, &["table", "ul", "div", "aside", "header", "footer", "section"]);
    for elem in cleaned.into_iter().rev() {
        let weight = class_weight(dom, elem);
        let score = candidates.scores.get(&elem).copied().unwrap_or(0.0);
        if weight + score < 0.0 {
            dom.drop_tree(elem);
            continue;
        }
        if dom.text_content(elem).matches(',').count() >= 10 {
            continue;
        }
        let mut counts: HashMap<&str, isize> = HashMap::new();
        for sub in dom.descendants(elem) {
            if let Some(tag) = TEXT_CLEAN_ELEMS.iter().find(|tag| dom.is(sub, tag)) {
                *counts.entry(tag).or_default() += 1;
            }
        }
        *counts.entry("li").or_default() -= 100;
        let hidden_inputs = dom
            .descendants(elem)
            .into_iter()
            .filter(|sub| dom.is(*sub, "input") && dom.get(*sub, "type") == Some("hidden"))
            .count() as isize;
        *counts.entry("input").or_default() -= hidden_inputs;
        let count = |tag: &str| counts.get(tag).copied().unwrap_or(0);
        let content_length = text_length(dom, elem);
        let density = link_density(dom, elem);
        let (p, img, li, input, embed) = (count("p"), count("img"), count("li"), count("input"), count("embed"));
        // Too many images, more items than paragraphs, more inputs than a third of the
        // paragraphs, too short, too many links for its weight, or embeds: it goes. Empty, it goes
        // unless long text sits on both sides.
        let to_remove = if (p != 0 && img as f64 > 1.0 + p as f64 * 1.3)
            || (li > p && !LIST_TAGS.contains(&dom.tag(elem)))
            || input as f64 > p as f64 / 3.0
            || (content_length < MIN_TEXT_LENGTH && img == 0)
            || (content_length < MIN_TEXT_LENGTH && img > 2)
            || density > if weight >= 25.0 { 0.5 } else { 0.2 }
            || (embed == 1 && content_length < 75)
            || embed > 1
        {
            true
        } else if content_length == 0 {
            let nearest = |siblings: Vec<Node>| {
                siblings.into_iter().map(|sibling| text_length(dom, sibling)).find(|length| *length > 0).unwrap_or(0)
            };
            nearest(dom.following_siblings(elem)) + nearest(dom.preceding_siblings(elem)) <= 1000
        } else {
            false
        };
        if to_remove {
            dom.drop_tree(elem);
        }
    }
    node
}

/// Readability's article from a copy of `tree`: the best candidate and its related siblings in a
/// new `<div>`, or the page's body when no candidate scores.
pub fn summary(dom: &mut Dom, tree: Node) -> Node {
    let root = dom.deep_copy(tree);
    dom.set_tail(root, None);
    for elem in dom.iter_tags(root, &["script", "style", "fencedframe", "select"]) {
        if elem != root {
            dom.drop_tree(elem);
        }
    }
    remove_unlikely_candidates(dom, root);
    transform_misused_divs(dom, root);
    let candidates = score_paragraphs(dom, root);
    // The highest score, the first one on a tie, as max() over the candidates in scoring order.
    let mut best: Option<(Node, f64)> = None;
    for node in &candidates.order {
        let score = candidates.scores[node];
        if best.is_none_or(|(_, best_score)| score > best_score) {
            best = Some((*node, score));
        }
    }
    let article = match best {
        Some((best, _)) => get_article(dom, &candidates, best),
        None => dom.children(root).iter().copied().find(|child| dom.is(*child, "body")).unwrap_or(root),
    };
    sanitize(dom, article, &candidates)
}

/// The class and id words of page chrome, for the reader-mode check (readability.js's list).
static READERABLE_UNLIKELY: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        r"-ad-|ai2html|banner|breadcrumbs|combx|comment|community|cover-wrap|disqus|extra|footer|gdpr|header|legends|menu|related|remark|replies|rss|shoutbox|sidebar|skyscraper|social|sponsor|supplemental|ad-break|agegate|pagination|pager|popup|yom-remote",
    )
});
static DISPLAY_NONE: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"display:\s*none"));

/// Whether a node is shown: no `display: none` style, no `hidden` attribute, no `aria-hidden`
/// (a fallback image excepted).
pub fn is_node_visible(dom: &Dom, node: Node) -> bool {
    if dom.get(node, "style").is_some_and(|style| DISPLAY_NONE.is_match(style)) {
        return false;
    }
    if dom.has(node, "hidden") {
        return false;
    }
    dom.get(node, "aria-hidden") != Some("true") || dom.get_or_empty(node, "class").contains("fallback-image")
}

/// The thresholds of the reader-mode check, and how it tells that a node is shown.
pub struct ReaderableOptions<'a> {
    pub min_content_length: usize,
    pub min_score: f64,
    pub visibility_checker: &'a dyn Fn(&Dom, Node) -> bool,
}

impl Default for ReaderableOptions<'_> {
    fn default() -> Self {
        ReaderableOptions { min_content_length: 140, min_score: 20.0, visibility_checker: &is_node_visible }
    }
}

/// Whether the page would read well in reader mode (readability.js's `isProbablyReaderable`):
/// its shown paragraphs, preformatted blocks, articles and divs with line breaks, outside page
/// chrome and list items holding paragraphs, score the square root of their length above the
/// minimum, and the sum passes the minimum score.
pub fn is_probably_readerable(dom: &Dom, tree: Node, options: &ReaderableOptions<'_>) -> bool {
    let mut nodes: Vec<Node> =
        dom.iter_tags(tree, &["p", "pre", "article"]).into_iter().filter(|node| *node != tree).collect();
    for line_break in dom.iter_tags(tree, &["br"]) {
        if let Some(parent) = dom.parent(line_break).filter(|parent| dom.is(*parent, "div"))
            && !nodes.contains(&parent)
        {
            nodes.push(parent);
        }
    }
    let mut score = 0.0;
    for node in nodes {
        if !(options.visibility_checker)(dom, node) {
            continue;
        }
        let class_and_id =
            format!("{} {}", dom.get_or_empty(node, "class"), dom.get_or_empty(node, "id")).to_lowercase();
        if READERABLE_UNLIKELY.is_match(&class_and_id) && !OK_MAYBE_CANDIDATE.is_match(&class_and_id) {
            continue;
        }
        if dom
            .parent(node)
            .is_some_and(|parent| dom.is(parent, "li") && dom.children(parent).iter().any(|child| dom.is(*child, "p")))
        {
            continue;
        }
        let length = dom.text_content(node).trim().chars().count();
        if length < options.min_content_length {
            continue;
        }
        score += ((length - options.min_content_length) as f64).sqrt();
        if score > options.min_score {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests;
