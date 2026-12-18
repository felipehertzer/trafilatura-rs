//! The extraction cascade and `bare_extraction`: the page loaded, its metadata read, the raw tree
//! pruned, then the main extractor, the comparison with readability and jusText, the baseline
//! rescue and the recall escalation, each stage engaging only when the one before under-delivered.

use std::collections::HashSet;
use std::sync::LazyLock;

use serde_json::Value;

use crate::baseline::{baseline_tree, html2txt_tree, json_paragraphs, parse_lenient_json};
use crate::decoding::decode_file;
use crate::deduplication::{SeenTexts, content_fingerprint, duplicate_test};
use crate::external::{compare_extraction, justext_rescue};
use crate::htmlprocessing::{convert_tags, link_text_share, page_link_texts, prune_unwanted_nodes, tree_cleaning};
use crate::json_metadata::JSON_ARTICLE_SCHEMA;
use crate::main_extractor::{DEFERRED_ATTR, elem_text, extract_comments, extract_content};
use crate::metadata::extract_metadata_tree;
use crate::parse::load_html;
use crate::pattern::Pattern;
use crate::settings::{Document, ESCALATION_MAX_LENGTH, Focus, Format, Options};
use crate::tree::{Dom, Node};
use crate::utils::{
    LANGID, casefold, char_len, check_html_lang, document_base_url, language_classifier, language_filter,
    normalize_unicode, py_isalpha, py_isspace, split_lines, trim,
};
use crate::xmlout::{
    META_ATTRIBUTES, build_html_output, build_json_output, control_xml_output, delete_element, format_references,
    json_string, keeps_empty, unescape_html, xml_to_csv, xml_to_text, xml_to_text_with,
};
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
fn extract_and_compare(
    dom: &mut Dom,
    cleaned_tree: Node,
    tree: Node,
    options: &Options,
    content: &mut Rescue<'_>,
) -> (Node, String) {
    let (body, text) = content(dom, cleaned_tree, options);
    if options.fast {
        return (body, text);
    }
    compare_extraction(dom, tree, body, text, options)
}

/// Stage 4's retry: stages 1 and 2 again in recall mode, without the baseline or another escalation.
fn recall_retry(dom: &mut Dom, tree: Node, options: &Options, url: Option<&str>) -> (Node, String) {
    let cleaned = prepare_tree(dom, tree, options, url);
    extract_and_compare(dom, cleaned, tree, options, &mut (Box::new(extract_content) as Rescue<'_>))
}

/// A stage of the escalation that gives a body and its text.
pub type Rescue<'a> = Box<dyn FnMut(&mut Dom, Node, &Options) -> (Node, String) + 'a>;
/// The text of the whole page.
pub type PageText<'a> = Box<dyn FnMut(&mut Dom, Node) -> String + 'a>;
/// The recall retry, given the page URL.
pub type Retry<'a> = Box<dyn FnMut(&mut Dom, Node, &Options, Option<&str>) -> (Node, String) + 'a>;

/// The stages of the extraction, which a caller may replace to watch or steer them: the main
/// extractor, and in the recall escalation the text of the whole page, the jusText rescue and the
/// recall retry (its options in recall mode, its own main extractor).
pub struct Stages<'a> {
    pub content: Rescue<'a>,
    pub page_text: PageText<'a>,
    pub justext: Rescue<'a>,
    pub retry: Retry<'a>,
}

impl Default for Stages<'_> {
    fn default() -> Self {
        Stages {
            content: Box::new(extract_content),
            page_text: Box::new(|dom, tree| html2txt_tree(dom, tree, true)),
            justext: Box::new(justext_rescue),
            retry: Box::new(recall_retry),
        }
    }
}

/// The extraction of a loaded page: the main text and the comments, each a body and its text.
pub struct Extracted {
    pub body: Node,
    pub text: String,
    pub comments_body: Node,
    pub comments: String,
}

/// The baseline rescue dumps the page's text: what it adds is the story when the frames missed it,
/// but a page of menus, "you might also like" lists and video carousels when the story is short.
const LINKED_RESCUE_SHARE: f64 = 0.5;

/// The lines a rescue adds to the current extraction are mostly the text of links to other pages.
fn adds_link_list(dom: &Dom, rescue: &str, current: &str, tree: Node, url: Option<&str>) -> bool {
    let current = trim(current);
    let added: Vec<String> = split_lines(rescue)
        .into_iter()
        .map(trim)
        .filter(|line| !line.is_empty() && !current.contains(line.as_str()))
        .collect();
    !added.is_empty() && link_text_share(&added, &page_link_texts(dom, tree, url)) >= LINKED_RESCUE_SHARE
}

/// The page's own schema.org article can carry the whole story while the page shows its beginning: a paywall serves
/// the opening and the subscription offers, and the data the publisher writes for search engines holds the rest. Its
/// articleBody is the story once the extraction shows less than this share of its words, with at least this much of
/// it (characters of the words not shown) missing. Measured on the scraper corpus: a teaser shows up to half of the
/// story (Gladstone News cuts it at about half), and a short regional story behind a gate misses 250 to 500 characters
/// of it.
const OWN_BODY_SHOWN_SHARE: f64 = 0.6;
const OWN_BODY_MIN_MISSING: usize = 200;
/// Words are compared in runs this long: the data's own punctuation, its cells run together ("62Prime:") or a caption
/// between two paragraphs on the page break a run, not the comparison.
const OWN_BODY_RUN: usize = 5;
/// The schema.org types whose articleBody is no story: a forum thread's, a social post's or a live blog's is a post
/// or a summary.
const NOT_OWN_BODY_TYPES: &[&str] = &["discussionforumposting", "socialmediaposting", "liveblogposting"];
/// A paragraph with this share of code punctuation, a statement's ";" and a block's "{" or an "=", is a script's text
/// the CMS left in the body when it took the <script> tags out: such a body is not the publisher's story alone.
const CODE_SYMBOLS: &[char] = &['{', '}', '(', ')', ';', '=', '[', ']'];
const CODE_SHARE: f64 = 0.05;

/// A paragraph that reads as a script statement rather than prose.
fn is_code(paragraph: &str) -> bool {
    let share = paragraph.chars().filter(|ch| CODE_SYMBOLS.contains(ch)).count() as f64 / char_len(paragraph) as f64;
    share >= CODE_SHARE && paragraph.contains(';') && (paragraph.contains('{') || paragraph.contains('='))
}

/// A headline that short ("News", "Home") names no one story.
const OWN_TITLE_MIN_LENGTH: usize = 15;
static NOT_WORD: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\W+"));
static PAGE_TITLES: LazyLock<XPath> = LazyLock::new(|| {
    XPath::compiled("//meta[@property=\"og:title\" or @name=\"twitter:title\"]/@content|//title/text()")
});
static H1: LazyLock<XPath> = LazyLock::new(|| XPath::compiled("//h1"));

/// Text compared by its words alone: case, punctuation and quote styles set aside.
fn words(text: &str) -> String {
    casefold(&NOT_WORD.replace_all(text, " ").split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Every object in parsed JSON-LD, @graph and nested ones included, but a live blog's updates: each is a post of the
/// page, not its article.
fn json_nodes(value: &Value) -> Vec<&serde_json::Map<String, Value>> {
    let mut nodes = Vec::new();
    let mut stack = vec![value];
    while let Some(node) = stack.pop() {
        match node {
            Value::Array(items) => stack.extend(items.iter().rev()),
            Value::Object(map) => {
                nodes.push(map);
                stack.extend(
                    map.iter()
                        .filter(|(key, item)| key.as_str() != "liveBlogUpdate" && (item.is_array() || item.is_object()))
                        .map(|(_, item)| item),
                );
            }
            _ => {}
        }
    }
    nodes
}

/// For each word of the body, whether the extraction shows it, within a run of OWN_BODY_RUN words.
fn shown_words(body: &[&str], shown: &[&str]) -> Vec<bool> {
    let runs: HashSet<&[&str]> = shown.windows(OWN_BODY_RUN).collect();
    let mut covered = vec![false; body.len()];
    for (index, window) in body.windows(OWN_BODY_RUN).enumerate() {
        if runs.contains(window) {
            covered[index..index + OWN_BODY_RUN].fill(true);
        }
    }
    covered
}

/// The page a schema.org node says it describes: its url, its @id, its mainEntityOfPage.
fn node_url_keys(node: &serde_json::Map<String, Value>) -> HashSet<String> {
    let mut values = vec![node.get("url"), node.get("@id")];
    match node.get("mainEntityOfPage") {
        Some(Value::Object(main)) => values.extend([main.get("@id"), main.get("url")]),
        main => values.push(main),
    }
    values
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|value| url_key(Some(value)))
        .filter(|key| !key.is_empty())
        .collect()
}

/// The page's titles by their words: its <h1> headings, its og:/twitter: titles, its <title>.
fn page_title_keys(dom: &Dom, tree: Node) -> HashSet<String> {
    let mut titles: Vec<String> = H1.select(dom, tree).into_iter().map(|h1| trim(&dom.text_content(h1))).collect();
    titles.extend(PAGE_TITLES.strings(dom, tree));
    titles.iter().map(|title| words(title)).filter(|key| char_len(key) >= OWN_TITLE_MIN_LENGTH).collect()
}

/// The paragraphs of the page's own schema.org article body: an article node whose URL is the page's (its canonical
/// link or the given URL), or whose headline is one of the page's titles. The longest when several qualify; an empty
/// list when none does. Another story's data (a page that embeds a wire story's schema) names neither. A body that
/// carries a script's text is not taken.
pub fn own_article_body(dom: &Dom, tree: Node, url: Option<&str>) -> Vec<String> {
    let mut page_keys: HashSet<String> =
        CANONICAL_HREFS.strings(dom, tree).iter().map(|href| url_key(Some(href))).collect();
    page_keys.insert(url_key(url));
    page_keys.remove("");
    let mut titles: Option<HashSet<String>> = None;
    let mut best: Vec<String> = Vec::new();
    for script in LD_JSON.select(dom, tree) {
        let text = dom.text_or_empty(script);
        if !text.contains("articleBody") {
            continue;
        }
        let Some(data) = parse_lenient_json(text) else { continue };
        for node in json_nodes(&data) {
            let Some(body) = node.get("articleBody").and_then(Value::as_str) else { continue };
            let kinds: Vec<String> = match node.get("@type") {
                Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(casefold).collect(),
                Some(Value::String(kind)) => vec![casefold(kind)],
                _ => Vec::new(),
            };
            if !kinds.iter().any(|kind| {
                JSON_ARTICLE_SCHEMA.contains(&kind.as_str()) && !NOT_OWN_BODY_TYPES.contains(&kind.as_str())
            }) {
                continue;
            }
            let mut own = !node_url_keys(node).is_disjoint(&page_keys);
            if !own {
                let headline = node.get("headline").and_then(Value::as_str).filter(|value| !value.is_empty());
                let headline = headline.or_else(|| node.get("name").and_then(Value::as_str)).unwrap_or("");
                // a headline written with character references ("US&#39;s") reads as the page's title
                own =
                    titles.get_or_insert_with(|| page_title_keys(dom, tree)).contains(&words(&unescape_html(headline)));
            }
            if own && char_len(body) > best.iter().map(|paragraph| char_len(paragraph)).sum::<usize>() {
                let paragraphs = json_paragraphs(body);
                if !paragraphs.iter().any(|paragraph| is_code(paragraph)) {
                    best = paragraphs;
                }
            }
        }
    }
    best
}

/// The page's own article body in place of an extraction that holds only its beginning.
///
/// The body must be longer than the extraction, which must show less than OWN_BODY_SHOWN_SHARE of its words and miss
/// at least OWN_BODY_MIN_MISSING characters of them. A full extraction is left alone, whatever the data's own wording.
/// What the extraction shows before the body's opening (a picture's caption, a summary box) stays; the opening and
/// everything after it (the gate, the offers) give way to the body. An extraction that shows no part of the story
/// (the subscription offer itself) gives way whole. None when the page has no such body.
pub fn own_body_for_beginning(
    dom: &mut Dom,
    body: Node,
    text: &str,
    tree: Node,
    url: Option<&str>,
) -> Option<(Node, String)> {
    let paragraphs = own_article_body(dom, tree, url);
    let joined = paragraphs.join(" ");
    if paragraphs.is_empty() || char_len(&joined) <= char_len(text) {
        return None;
    }
    let body_words = words(&joined);
    let body_words: Vec<&str> = body_words.split(' ').filter(|word| !word.is_empty()).collect();
    let shown = words(text);
    let shown: Vec<&str> = shown.split(' ').filter(|word| !word.is_empty()).collect();
    let covered = shown_words(&body_words, &shown);
    let missing: usize =
        body_words.iter().zip(&covered).filter(|(_, shown)| !**shown).map(|(word, _)| char_len(word) + 1).sum();
    let shown_count = covered.iter().filter(|shown| **shown).count();
    if shown_count as f64 >= OWN_BODY_SHOWN_SHARE * body_words.len() as f64 || missing < OWN_BODY_MIN_MISSING {
        return None;
    }
    let opening: String = body_words.join(" ").chars().take(80).collect();
    let children: Vec<Node> = dom.children(body).to_vec();
    let kept: Vec<Node> =
        match children.iter().position(|child| words(&dom.itertext(*child).join(" ")).contains(&opening)) {
            Some(index) => children[..index].to_vec(),
            None => Vec::new(),
        };
    let own = dom.element("body");
    for child in kept {
        let copy = dom.deep_copy(child);
        dom.append(own, copy);
    }
    for paragraph in paragraphs {
        let element = dom.sub_element(own, "p");
        dom.set_text(element, Some(paragraph));
    }
    let own_text = dom.itertext(own).join(" ").trim().to_owned();
    Some((own, own_text))
}

/// The main text and comments of a loaded page: the raw tree pruned (appended articles, page
/// chrome, comment sections unless they are captured), then the cascade.
pub fn trafilatura_sequence(dom: &mut Dom, tree: Node, options: &Options, url: Option<&str>) -> Extracted {
    trafilatura_sequence_with(dom, tree, options, url, &mut Stages::default())
}

/// `trafilatura_sequence` with the escalation's stages given.
pub fn trafilatura_sequence_with(
    dom: &mut Dom,
    tree: Node,
    options: &Options,
    url: Option<&str>,
    stages: &mut Stages<'_>,
) -> Extracted {
    let is_forum = is_forum_thread_page(dom, tree);
    // raw-tree prune, so that the other extractors inherit it
    let containers = find_appended_containers(dom, tree);
    if !containers.is_empty() {
        prune_appended_articles(dom, tree, url, &containers);
    }
    let raw_prune: &[XPath] =
        if containers.is_empty() { &RAW_TREE_PRUNE_NO_CONTAINER_XPATH } else { &RAW_TREE_PRUNE_XPATH };
    prune_unwanted_nodes(dom, tree, raw_prune, false, 0, false);
    // comments off: pruned from the raw tree, so that every stage inherits it (lists are still ol/ul)
    if !options.comments && (options.focus == Focus::Precision || !is_forum) {
        prune_unwanted_nodes(dom, tree, &REMOVE_COMMENTS_AND_LISTS_XPATH, false, 0, false);
    }
    let mut cleaned_tree = prepare_tree(dom, tree, options, url);

    let mut comments_body = dom.element("body");
    let mut comments = String::new();
    let mut forum_posts: Option<Node> = None;
    if options.comments {
        (comments_body, comments) = extract_comments(dom, cleaned_tree, options);
        if !comments.is_empty() && is_forum {
            // a thread forum: the comments are the posts, the body comes from the raw tree; the
            // capture is kept aside, salvaged below if the cascade drops the posts
            forum_posts = Some(comments_body);
            comments_body = dom.element("body");
            comments = String::new();
            cleaned_tree = prepare_tree(dom, tree, options, url);
        }
    }
    if options.focus == Focus::Precision && !is_forum {
        // after the conversion, lists are <list> here
        cleaned_tree = prune_unwanted_nodes(dom, cleaned_tree, &REMOVE_COMMENTS_XPATH, false, 0, false);
    }

    let (mut body, mut text) = extract_and_compare(dom, cleaned_tree, tree, options, &mut stages.content);

    // 3. the page's own article body, when the extraction shows only its beginning (a paywall): it is the story, so
    // the rescues below, which look for more of the page, have nothing to add
    let own = own_body_for_beginning(dom, body, &text, tree, url.or(options.url.as_deref()));
    let has_own = own.is_some();
    if let Some((own_body, own_text)) = own {
        (body, text) = (own_body, own_text);
        forum_posts = None;
    }

    // 4. the baseline on the raw tree, taken only when it has more text
    if !has_own && char_len(&text) < options.min_extracted_size && options.focus != Focus::Precision {
        // captured comments come apart: out of the dump
        let source = if comments.is_empty() {
            tree
        } else {
            let copy = dom.deep_copy(tree);
            prune_unwanted_nodes(dom, copy, &REMOVE_COMMENTS_AND_LISTS_XPATH, false, 0, false)
        };
        let (baseline_body, baseline_text, baseline_len) = baseline_tree(dom, source);
        if baseline_len > char_len(&text)
            && !adds_link_list(dom, &baseline_text, &text, source, url.or(options.url.as_deref()))
        {
            (body, text) = (baseline_body, baseline_text);
            // the dump saw the whole page: missing posts are page furniture, not lost
            forum_posts = None;
        }
    }

    // 5. a short text covering little of the page: jusText, then (balanced) a recall retry
    let len_text = char_len(&text);
    if !has_own
        && options.focus != Focus::Precision
        && (options.focus == Focus::Balanced || !options.fast)
        && 0 < len_text
        && len_text < ESCALATION_MAX_LENGTH
        && (len_text as f64) < ESCALATION_PAGE_SHARE * char_len(&(stages.page_text)(dom, tree)) as f64
    {
        // comment sections out of the escalation input when captured (ol/ul lists too when some
        // were); not on a thread forum, where the retry rescues the posts
        let escalation_tree = if is_forum || !options.comments {
            tree
        } else {
            let copy = dom.deep_copy(tree);
            let prune: &[XPath] =
                if comments.is_empty() { &REMOVE_COMMENTS_XPATH } else { &REMOVE_COMMENTS_AND_LISTS_XPATH };
            prune_unwanted_nodes(dom, copy, prune, false, 0, false)
        };
        let mut justext_text = String::new();
        let mut justext_body = None;
        if !options.fast {
            let (found_body, found_text) = (stages.justext)(dom, escalation_tree, options);
            (justext_body, justext_text) = (Some(found_body), found_text);
        }
        if char_len(&justext_text) as f64 > ESCALATION_JUSTEXT_RATIO * len_text as f64 {
            (body, text) = (justext_body.expect("jusText ran"), justext_text);
            forum_posts = None;
        } else if options.focus != Focus::Recall {
            let recall_options = Options { focus: Focus::Recall, ..options.clone() };
            let (retry_body, retry_text) = (stages.retry)(dom, escalation_tree, &recall_options, url);
            let retry_len = char_len(&retry_text);
            if retry_len >= options.min_extracted_size && retry_len as f64 > ESCALATION_ACCEPT_RATIO * len_text as f64 {
                (body, text) = (retry_body, retry_text);
                forum_posts = None;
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

    if let Some(posts) = forum_posts {
        // a gate (escalation length, precision) kept the cascade from the posts: the ones missing
        // from the body are appended
        let existing: Vec<String> =
            dom.children(body).iter().map(|child| elem_text(dom, *child)).filter(|text| !text.is_empty()).collect();
        let existing = existing.join("\n");
        let salvaged: Vec<Node> = dom
            .children(posts)
            .iter()
            .copied()
            .filter(|post| {
                let post_text = elem_text(dom, *post);
                !post_text.is_empty() && !existing.contains(&post_text)
            })
            .collect();
        if !salvaged.is_empty() {
            for post in salvaged {
                dom.append(body, post);
            }
            text = dom.itertext(body).join(" ").trim().to_owned();
        }
    }
    Extracted { body, text, comments_body, comments }
}

/// The page's metadata and main text, or None for a page with no text (or no HTML), one with a
/// blacklisted URL, or without the metadata asked for.
///
/// `prune_xpath`: what to remove from the page before the extraction, at the caller's word.
pub fn bare_extraction(html: impl AsRef<[u8]>, options: &Options, prune_xpath: &[XPath]) -> Option<(Dom, Document)> {
    bare_extraction_with(html, options, prune_xpath, &mut Stages::default())
}

/// `bare_extraction` with the escalation's stages given.
pub fn bare_extraction_with(
    html: impl AsRef<[u8]>,
    options: &Options,
    prune_xpath: &[XPath],
    stages: &mut Stages<'_>,
) -> Option<(Dom, Document)> {
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, &decode_file(html.as_ref(), Some(options.max_file_size)))?;
    extraction_on_tree(dom, tree, options, prune_xpath, stages)
}

/// `bare_extraction` of a page already loaded (`parse::load_html`): for a caller that changes the
/// page's tree before the extraction reads it.
pub fn bare_extraction_tree(dom: Dom, tree: Node, options: &Options, prune_xpath: &[XPath]) -> Option<(Dom, Document)> {
    extraction_on_tree(dom, tree, options, prune_xpath, &mut Stages::default())
}

fn extraction_on_tree(
    mut dom: Dom,
    tree: Node,
    options: &Options,
    prune_xpath: &[XPath],
    stages: &mut Stages<'_>,
) -> Option<(Dom, Document)> {
    // each text counts once per extraction
    let counting;
    let options = if options.dedup {
        counting = Options { dedup_seen: Some(SeenTexts::default()), ..options.clone() };
        &counting
    } else {
        options
    };
    let url = options.url.clone();
    // the quick check of the declared language, when no language model reads the text
    if let Some(lang) = &options.lang
        && (options.fast || !LANGID)
        && !check_html_lang(&dom, tree, lang, false)
    {
        return None;
    }
    let mut document = if options.with_metadata() {
        let document =
            extract_metadata_tree(&mut dom, tree, url.as_deref(), &options.date_params, &options.author_blacklist);
        // cut short if the given or extracted URL is blacklisted
        if [url.as_deref(), document.url.as_deref()]
            .iter()
            .flatten()
            .any(|found| options.url_blacklist.contains(*found))
        {
            return None;
        }
        // cut short if core elements are missing
        if options.only_with_metadata && (document.date.is_none() || document.title.is_none() || document.url.is_none())
        {
            return None;
        }
        document
    } else {
        Document::default()
    };
    // links and images resolve against <base href> joined with the page URL, else the page URL
    let base_url = document_base_url(&dom, tree, url.as_deref().or(document.url.as_deref()));
    let options = Options { url: base_url.clone(), ..options.clone() };
    if !prune_xpath.is_empty() {
        prune_unwanted_nodes(&mut dom, tree, prune_xpath, false, 0, false);
    }
    let Extracted { body, text, comments_body, comments } =
        trafilatura_sequence_with(&mut dom, tree, &options, base_url.as_deref(), stages);
    let (len_text, len_comments) = (char_len(&text), char_len(&comments));
    if let Some(max_tree_size) = options.max_tree_size {
        if dom.len(body) > max_tree_size {
            dom.strip_tags(body, |tag| tag == "hi");
        }
        if dom.len(body) > max_tree_size {
            return None;
        }
    }
    if len_text < options.min_output_size && len_comments < options.min_output_comm_size {
        return None;
    }
    // a document seen too often
    if options.dedup && duplicate_test(&dom, body, &options) {
        return None;
    }
    // the language the text is in
    if let Some(lang) = &options.lang {
        if language_filter(&text, &comments, lang, &mut document) {
            return None;
        }
    } else if options.with_metadata() && LANGID {
        document.language = language_classifier(&text, &comments);
    }
    if options.format == Format::Python {
        let text = xml_to_text(&mut dom, Some(body), options.formatting);
        if options.comments {
            document.comments = Some(xml_to_text(&mut dom, Some(comments_body), options.formatting));
            document.commentsbody = Some(comments_body);
        }
        document.raw_text = Some(text.clone());
        document.text = Some(text);
    } else {
        document.raw_text = Some(text);
        document.commentsbody = Some(comments_body);
    }
    document.body = Some(body);
    Some((dom, document))
}

/// The page's text in the format the options name, or None (see `bare_extraction`).
pub fn extract(
    html: impl AsRef<[u8]>,
    options: &Options,
    prune_xpath: &[XPath],
    record_id: Option<&str>,
) -> Option<String> {
    extract_with(html, options, prune_xpath, record_id, &mut Stages::default())
}

/// `extract` with the escalation's stages given.
pub fn extract_with(
    html: impl AsRef<[u8]>,
    options: &Options,
    prune_xpath: &[XPath],
    record_id: Option<&str>,
    stages: &mut Stages<'_>,
) -> Option<String> {
    internal_extraction(html, options, prune_xpath, record_id, stages).and_then(|(_, document)| document.text)
}

/// The page's document, its metadata extracted, with its text in the format the options name, or
/// None.
pub fn extract_with_metadata(
    html: impl AsRef<[u8]>,
    options: &Options,
    prune_xpath: &[XPath],
    record_id: Option<&str>,
) -> Option<(Dom, Document)> {
    let options = Options { with_metadata: true, ..options.clone() };
    internal_extraction(html, &options, prune_xpath, record_id, &mut Stages::default())
}

/// The extraction and the conversion to the output format.
fn internal_extraction(
    html: impl AsRef<[u8]>,
    options: &Options,
    prune_xpath: &[XPath],
    record_id: Option<&str>,
    stages: &mut Stages<'_>,
) -> Option<(Dom, Document)> {
    assert!(options.format != Format::Python, "'python' format only usable in bare_extraction() function");
    let (mut dom, mut document) = bare_extraction_with(html, options, prune_xpath, stages)?;
    // the text formats only give the ID and fingerprint in their metadata header
    if !options.format.is_text() || options.with_metadata() {
        document.id = record_id.map(str::to_owned);
        if let Some(raw_text) = &document.raw_text {
            let title = document.title.as_deref().unwrap_or("None");
            document.fingerprint = Some(content_fingerprint(&format!("{title} {raw_text}")));
        }
    }
    document.text = Some(determine_returnstring(&mut dom, &mut document, options));
    Some((dom, document))
}

/// The document in the output format, NFC-normalized.
pub fn determine_returnstring(dom: &mut Dom, document: &mut Document, options: &Options) -> String {
    let body = document.body.unwrap_or_else(|| dom.element("body"));
    let returned = match options.format {
        Format::Xml | Format::XmlTei => {
            // last cleaning
            for element in dom.descendants(body) {
                if dom.is_empty(element)
                    && dom.text(element).is_none_or(str::is_empty)
                    && dom.tail(element).is_none_or(str::is_empty)
                    && !keeps_empty(dom, element)
                {
                    delete_element(dom, element, false);
                }
            }
            control_xml_output(dom, document, options)
        }
        Format::Csv => xml_to_csv(dom, document, options.formatting),
        Format::Json => build_json_output(dom, document, options.with_metadata()),
        Format::Html => build_html_output(dom, document, options.with_metadata()),
        _ => {
            let mut header = String::new();
            if options.with_metadata() {
                let fields: String = META_ATTRIBUTES
                    .iter()
                    .filter_map(|attribute| metadata_value(document, attribute).map(|value| (attribute, value)))
                    .map(|(attribute, value)| match value {
                        MetaValue::Text(text) => format!("{attribute}: {}\n", yaml_scalar(&text)),
                        // a JSON array is a valid flow sequence, the repr of a Python list is not
                        // when a value holds a backslash or both kinds of quotes
                        MetaValue::List(items) => format!("{attribute}: {}\n", json_list(&items)),
                    })
                    .collect();
                header = format!("---\n{fields}---\n");
            }
            // numbered reference links: one table for the text and the comments
            let mut references = options.link_references.then(Vec::new);
            let mut text =
                format!("{header}{}", xml_to_text_with(dom, Some(body), options.formatting, &mut references));
            if let Some(comments_body) = document.commentsbody {
                let comments = xml_to_text_with(dom, Some(comments_body), options.formatting, &mut references);
                text = format!("{text}\n{comments}").trim().to_owned();
            }
            if let Some(references) = references.filter(|references| !references.is_empty()) {
                let definitions = format_references(&references);
                text = if text.is_empty() { definitions } else { format!("{text}\n\n{definitions}") };
            }
            text
        }
    };
    normalize_unicode(&returned)
}

/// A metadata value: text, or a list (categories, tags).
pub enum MetaValue {
    Text(String),
    List(Vec<String>),
}

/// A metadata field of the document by its name, when set.
pub fn metadata_value(document: &Document, attribute: &str) -> Option<MetaValue> {
    let text = |value: &Option<String>| value.clone().filter(|value| !value.is_empty()).map(MetaValue::Text);
    match attribute {
        "title" => text(&document.title),
        "author" => text(&document.author),
        "url" => text(&document.url),
        "hostname" => text(&document.hostname),
        "description" => text(&document.description),
        "sitename" => text(&document.sitename),
        "date" => text(&document.date),
        "categories" => (!document.categories.is_empty()).then(|| MetaValue::List(document.categories.clone())),
        "tags" => (!document.tags.is_empty()).then(|| MetaValue::List(document.tags.clone())),
        "fingerprint" => text(&document.fingerprint),
        "id" => text(&document.id),
        "license" => text(&document.license),
        "language" => text(&document.language),
        "image" => text(&document.image),
        "pagetype" => text(&document.pagetype),
        "filedate" => text(&document.filedate),
        _ => None,
    }
}

const YAML_RESERVED: &[&str] = &["true", "false", "yes", "no", "on", "off", "y", "n", "null", "none", "~"];

/// A metadata string as a YAML scalar: plain when it can be, else double-quoted JSON.
pub fn yaml_scalar(value: &str) -> String {
    let plain = !value.is_empty()
        && value == value.trim_matches(py_isspace)
        && value.chars().next().is_some_and(py_isalpha)
        && !value.contains(": ")
        && !value.contains(" #")
        && !value.ends_with(':')
        && !YAML_RESERVED.contains(&value.to_lowercase().as_str())
        && value.chars().all(|ch| ch >= ' ' && ch != '\u{7f}');
    if plain { value.to_owned() } else { json_string(value) }
}

/// A list as a flow sequence, written as JSON: `["a", "b"]`.
fn json_list(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|item| json_string(item)).collect();
    format!("[{}]", quoted.join(", "))
}

#[cfg(test)]
mod tests;
