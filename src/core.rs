//! The extraction cascade and `bare_extraction`: the page loaded, its metadata read, the raw tree
//! pruned, then the main extractor, the comparison with readability and jusText, the baseline
//! rescue and the recall escalation, each stage engaging only when the one before under-delivered.

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::baseline::{baseline_tree, html2txt_tree};
use crate::external::{compare_extraction, justext_rescue};
use crate::htmlprocessing::{convert_tags, prune_unwanted_nodes, tree_cleaning};
use crate::main_extractor::{DEFERRED_ATTR, extract_content};
use crate::metadata::extract_metadata_tree;
use crate::parse::load_html;
use crate::pattern::Pattern;
use crate::settings::{Document, ESCALATION_MAX_LENGTH, Focus, Options};
use crate::tree::{Dom, Node};
use crate::utils::{casefold, char_len, document_base_url};
use crate::xmlout::xml_to_text;
use crate::xpath::XPath;
use crate::xpaths::{
    APPENDED_ARTICLES_XPATH, RAW_TREE_PRUNE_NO_CONTAINER_XPATH, RAW_TREE_PRUNE_XPATH, REMOVE_COMMENTS_AND_LISTS_XPATH,
    REMOVE_COMMENTS_XPATH,
};

/// Recall escalation: a short extraction covering less than this share of the page text is
/// retried. The three values were calibrated together against the benchmark suites.
const ESCALATION_PAGE_SHARE: f64 = 0.2;
/// The retry is taken when it is this much longer.
const ESCALATION_ACCEPT_RATIO: f64 = 1.5;
/// jusText over-includes rather than stopping at page boundaries: it needs a stricter bar.
const ESCALATION_JUSTEXT_RATIO: f64 = 2.0;

static DISCUSSION_FORUM_POSTING: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(r#""@type"\s*:\s*"DiscussionForumPosting"|"@type"\s*:\s*\[[^\]]*"DiscussionForumPosting""#)
});
static LD_JSON: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(".//script[@type=\"application/ld+json\"]"));
static CANONICAL_HREFS: LazyLock<XPath> = LazyLock::new(|| XPath::compiled("//link[@rel=\"canonical\"]/@href"));
static URL_SCHEME_WWW: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"^https?://(?:www\.)?"));
const PERMALINK_ATTRS: &[&str] = &["rel", "data-url", "data-permalink", "data-href", "data-link", "data-post-url"];

/// A thread-forum page, where the posts sit in the containers otherwise pruned as comments: one
/// that declares a schema.org DiscussionForumPosting.
fn is_forum_thread_page(dom: &Dom, tree: Node) -> bool {
    LD_JSON.select(dom, tree).into_iter().any(|script| DISCUSSION_FORUM_POSTING.is_match(dom.text_or_empty(script)))
}

/// A URL for comparison: no fragment, query, final slash, scheme or "www.".
fn url_key(value: Option<&str>) -> String {
    let Some(value) = value.filter(|value| !value.is_empty()) else { return String::new() };
    let value = value.trim();
    let value = value.split('#').next().unwrap_or("").split('?').next().unwrap_or("").trim_end_matches('/');
    casefold(&URL_SCHEME_WWW.replace_all(value, ""))
}

/// The infinite-scroll containers of a page.
fn find_appended_containers(dom: &Dom, tree: Node) -> Vec<Node> {
    APPENDED_ARTICLES_XPATH.iter().flat_map(|expression| expression.select(dom, tree)).collect()
}

/// Keep the current article of an infinite-scroll container, the one marked with its own
/// permalink, and drop the articles appended after it; the container is unwrapped so the raw
/// prune, which decides on unmarked containers, leaves the article.
fn prune_appended_articles(dom: &mut Dom, tree: Node, url: Option<&str>, containers: &[Node]) {
    let mut keys: HashSet<String> = CANONICAL_HREFS.strings(dom, tree).iter().map(|href| url_key(Some(href))).collect();
    keys.insert(url_key(url));
    keys.remove("");
    for &container in containers {
        if dom.parent(container).is_none() {
            continue;
        }
        let current = dom.descendants(container).into_iter().find(|element| {
            PERMALINK_ATTRS.iter().any(|attr| {
                dom.get(*element, attr).is_some_and(|value| !value.is_empty() && keys.contains(&url_key(Some(value))))
            })
        });
        let Some(mut current) = current else { continue };
        while let Some(parent) = dom.parent(current).filter(|parent| *parent != container) {
            current = parent;
        }
        for child in dom.children(container).to_vec() {
            if child != current {
                dom.drop_tree(child);
            }
        }
        dom.drop_tag(container);
    }
}

/// A cleaned and converted copy of the raw tree.
fn prepare_tree(dom: &mut Dom, tree: Node, options: &Options, url: Option<&str>) -> Node {
    let copy = dom.deep_copy(tree);
    let cleaned = tree_cleaning(dom, copy, options);
    convert_tags(dom, cleaned, options, url)
}

/// Stages 1 and 2: the main extractor, then the comparison with the other extractors unless fast.
fn extract_and_compare(dom: &mut Dom, cleaned_tree: Node, tree: Node, options: &Options) -> (Node, String) {
    let (body, text) = extract_content(dom, cleaned_tree, options);
    if options.fast {
        return (body, text);
    }
    compare_extraction(dom, tree, body, text, options)
}

/// Stage 4's retry: stages 1 and 2 again in recall mode, without the baseline or another escalation.
fn recall_retry(dom: &mut Dom, tree: Node, options: &Options, url: Option<&str>) -> (Node, String) {
    let cleaned = prepare_tree(dom, tree, options, url);
    extract_and_compare(dom, cleaned, tree, options)
}

/// The main text of a loaded page, with its text: the raw tree pruned (appended articles, page
/// chrome, comment sections), then the cascade.
pub fn trafilatura_sequence(dom: &mut Dom, tree: Node, options: &Options, url: Option<&str>) -> (Node, String) {
    let is_forum = is_forum_thread_page(dom, tree);
    let containers = find_appended_containers(dom, tree);
    if !containers.is_empty() {
        prune_appended_articles(dom, tree, url, &containers);
    }
    let raw_prune: &[XPath] =
        if containers.is_empty() { &RAW_TREE_PRUNE_NO_CONTAINER_XPATH } else { &RAW_TREE_PRUNE_XPATH };
    prune_unwanted_nodes(dom, tree, raw_prune, false, 0, false);
    if options.focus == Focus::Precision || !is_forum {
        prune_unwanted_nodes(dom, tree, &REMOVE_COMMENTS_AND_LISTS_XPATH, false, 0, false);
    }
    let mut cleaned_tree = prepare_tree(dom, tree, options, url);
    if options.focus == Focus::Precision && !is_forum {
        cleaned_tree = prune_unwanted_nodes(dom, cleaned_tree, &REMOVE_COMMENTS_XPATH, false, 0, false);
    }

    let (mut body, mut text) = extract_and_compare(dom, cleaned_tree, tree, options);

    // 3. the baseline on the raw tree, taken only when it has more text
    if char_len(&text) < options.min_extracted_size && options.focus != Focus::Precision {
        let (baseline_body, baseline_text, baseline_len) = baseline_tree(dom, tree);
        if baseline_len > char_len(&text) {
            (body, text) = (baseline_body, baseline_text);
        }
    }

    // 4. a short text covering little of the page: jusText, then (balanced) a recall retry
    let len_text = char_len(&text);
    if options.focus != Focus::Precision
        && (options.focus == Focus::Balanced || !options.fast)
        && 0 < len_text
        && len_text < ESCALATION_MAX_LENGTH
        && (len_text as f64) < ESCALATION_PAGE_SHARE * char_len(&html2txt_tree(dom, tree, true)) as f64
    {
        let mut justext_text = String::new();
        let mut justext_body = None;
        if !options.fast {
            let (found_body, found_text) = justext_rescue(dom, tree, options);
            (justext_body, justext_text) = (Some(found_body), found_text);
        }
        if char_len(&justext_text) as f64 > ESCALATION_JUSTEXT_RATIO * len_text as f64 {
            (body, text) = (justext_body.expect("jusText ran"), justext_text);
        } else if options.focus != Focus::Recall {
            let recall_options = Options { focus: Focus::Recall, ..options.clone() };
            let (retry_body, retry_text) = recall_retry(dom, tree, &recall_options, url);
            let retry_len = char_len(&retry_text);
            if retry_len >= options.min_extracted_size && retry_len as f64 > ESCALATION_ACCEPT_RATIO * len_text as f64 {
                (body, text) = (retry_body, retry_text);
            }
        }
    }

    // lists recovered after a colon stayed out of the lengths above: they count now
    let deferred: Vec<Node> = dom
        .children(body)
        .iter()
        .copied()
        .filter(|child| dom.is(*child, "list") && dom.has(*child, DEFERRED_ATTR))
        .collect();
    if !deferred.is_empty() {
        for list in deferred {
            dom.remove_attr(list, DEFERRED_ATTR);
        }
        text = dom.itertext(body).join(" ").trim().to_owned();
    }
    (body, text)
}

/// The page's metadata and main text, or None for a page with no text (or no HTML).
///
/// `prune_xpath`: what to remove from the page before the extraction, at the caller's word.
pub fn bare_extraction(html: &str, options: &Options, prune_xpath: &[XPath]) -> Option<(Dom, Document)> {
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, html)?;
    let url = options.url.clone();
    let mut document = if options.with_metadata {
        extract_metadata_tree(&mut dom, tree, url.as_deref(), &options.author_blacklist)
    } else {
        Document::default()
    };
    let base_url = document_base_url(&dom, tree, url.as_deref().or(document.url.as_deref()));
    let options = Options { url: base_url.clone(), ..options.clone() };
    if !prune_xpath.is_empty() {
        prune_unwanted_nodes(&mut dom, tree, prune_xpath, false, 0, false);
    }
    let (body, text) = trafilatura_sequence(&mut dom, tree, &options, base_url.as_deref());
    if let Some(max_tree_size) = options.max_tree_size {
        if dom.len(body) > max_tree_size {
            dom.strip_tags(body, |tag| tag == "hi");
        }
        if dom.len(body) > max_tree_size {
            return None;
        }
    }
    if char_len(&text) < options.min_output_size && 0 < options.min_output_comm_size {
        return None;
    }
    let text = xml_to_text(&mut dom, Some(body));
    document.raw_text = Some(text.clone());
    document.text = Some(text);
    document.body = Some(body);
    Some((dom, document))
}

#[cfg(test)]
mod tests;
