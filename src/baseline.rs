//! The baseline rescue: text from embedded JSON (schema.org properties, Discourse posts), article
//! tags, text paragraphs, teaser descriptions, or the whole body; and `html2txt`, the page's
//! whole text.

use std::fmt::Write;
use std::sync::LazyLock;

use serde_json::Value;

use crate::decoding::decode_file;
use crate::parse::{copy_clean_tree, load_html};
use crate::pattern::Pattern;
use crate::settings::{BASELINE_INTERFACE_XPATH, BASIC_CLEAN_XPATH, DEDUPE_SCAN_CAP, MIN_DUPLICATE_LENGTH};
use crate::tree::{Dom, Node};
use crate::utils::{char_len, remove_control_characters, split_lines, trim};
use crate::xmlout::{delete_element, unescape_html};
use crate::xpath::XPath;

const HTML_TAG_NAMES: &str = "a|abbr|address|article|aside|b|blockquote|body|br|caption|cite|code|dd|del|div|dl|dt|\
em|figcaption|figure|footer|h[1-6]|head|header|hr|html|i|img|ins|kbd|li|main|mark|nav|\
ol|p|pre|q|quote|s|section|small|span|strong|sub|summary|sup|table|tbody|td|tfoot|th|\
thead|time|title|tr|u|ul";

/// Real markup (not comparison-operator prose): a closing tag, a bare or self-closing tag, or one
/// with an attribute.
static HTML_MARKUP: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(&format!(r"</(?:{HTML_TAG_NAMES})>|<(?:{HTML_TAG_NAMES})(?:/?>|\s[^<>=]*=[^<>]*>)"))
});

/// Remove the sections baseline() and html2txt() leave out.
pub fn basic_cleaning(dom: &mut Dom, tree: Node) -> Node {
    for elem in BASIC_CLEAN_XPATH.select(dom, tree) {
        delete_element(dom, elem, true);
    }
    tree
}

const JSON_TEXT_KEYS: &[&str] = &["articleBody", "reviewBody"];
const DESCRIPTION_TYPES: &[&str] = &["Product", "VideoObject"];
static JSON_HOOKS: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(r#"articleBody|reviewBody|recipeInstructions|acceptedAnswer|"Product"|"VideoObject"|"HowTo""#)
});
/// A strategy must gather more text than this to be accepted.
const MIN_CONTENT_LENGTH: usize = 100;

fn as_list(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
    }
}

/// `@type` as text: a string, or the strings of a list joined.
pub fn type_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
        _ => String::new(),
    }
}

fn walk_json(node: Option<&Value>, bodies: &mut Vec<String>, teasers: &mut Vec<String>) {
    for item in as_list(node) {
        let Some(object) = item.as_object() else { continue };
        for key in JSON_TEXT_KEYS {
            if let Some(text) = object.get(*key).and_then(Value::as_str).filter(|text| !text.is_empty()) {
                bodies.push(text.to_owned());
            }
        }
        for key in ["recipeInstructions", "step"] {
            for step in as_list(object.get(key)) {
                match step {
                    Value::String(text) => bodies.push(text.clone()),
                    Value::Object(inner) => {
                        let mut subs = vec![step];
                        subs.extend(as_list(inner.get("itemListElement")));
                        for sub in subs {
                            if let Some(text) = sub.get("text").and_then(Value::as_str) {
                                bodies.push(text.to_owned());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(text) = object.get("acceptedAnswer").and_then(|answer| answer.get("text")).and_then(Value::as_str) {
            bodies.push(text.to_owned());
        }
        let kind = type_text(object.get("@type"));
        if DESCRIPTION_TYPES.iter().any(|name| kind.contains(name))
            && let Some(description) = object.get("description").and_then(Value::as_str)
        {
            teasers.push(description.to_owned());
        }
        for container in ["@graph", "mainEntity"] {
            walk_json(object.get(container), bodies, teasers);
        }
    }
}

/// JSON as pages write it: raw tabs and newlines inside strings are read as escaped.
pub fn parse_lenient_json(text: &str) -> Option<Value> {
    if let Ok(value) = serde_json::from_str(text) {
        return Some(value);
    }
    let mut escaped = String::with_capacity(text.len());
    let (mut in_string, mut backslash) = (false, false);
    for ch in text.chars() {
        if in_string {
            if backslash {
                backslash = false;
            } else if ch == '\\' {
                backslash = true;
            } else if ch == '"' {
                in_string = false;
            } else if (ch as u32) < 0x20 {
                let _ = write!(escaped, "\\u{:04x}", ch as u32);
                continue;
            }
        } else if ch == '"' {
            in_string = true;
        }
        escaped.push(ch);
    }
    serde_json::from_str(&escaped).ok()
}

static DATA_PRELOADED: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(".//div[@id='data-preloaded']"));

/// The post HTML Discourse forums preload into an attribute.
fn discourse_texts(dom: &Dom, tree: Node) -> Vec<String> {
    let Some(node) = DATA_PRELOADED.select(dom, tree).into_iter().next() else { return Vec::new() };
    let Some(Value::Object(preloaded)) = serde_json::from_str::<Value>(dom.get_or_empty(node, "data-preloaded")).ok()
    else {
        return Vec::new();
    };
    let mut texts = Vec::new();
    for (key, value) in &preloaded {
        if !key.starts_with("topic_") {
            continue;
        }
        let Some(inner) = value.as_str().and_then(|text| serde_json::from_str::<Value>(text).ok()) else { continue };
        let Some(posts) = inner.get("post_stream").and_then(|stream| stream.get("posts")).and_then(Value::as_array)
        else {
            continue;
        };
        texts.extend(posts.iter().filter_map(|post| post.get("cooked").and_then(Value::as_str)).map(str::to_owned));
    }
    texts
}

/// Clean text from an embedded-JSON value that may carry (escaped) HTML markup.
fn render_text(raw: &str) -> String {
    let raw = remove_control_characters(&unescape_html(raw));
    if HTML_MARKUP.is_match(&raw) {
        // The markup as the content of a page's body, in a `div` of its own.
        let mut dom = Dom::new();
        if let Some(root) = load_html(&mut dom, &format!("<html><body>{raw}</body></html>"))
            && let Some(body) = dom.children(root).iter().copied().find(|child| dom.is(*child, "body"))
        {
            dom.set_tag(body, "div");
            return block_text(&mut dom, body);
        }
    }
    trim(&raw)
}

/// One paragraph per text in a new body, long repeats dropped when `dedupe` (while the text
/// gathered is under `scan_cap` characters).
fn build_body(dom: &mut Dom, texts: impl IntoIterator<Item = String>, dedupe: bool, scan_cap: usize) -> (Node, String) {
    let body = dom.element("body");
    let mut joined = String::new();
    for text in texts {
        let text = remove_control_characters(&text);
        if !text.is_empty()
            && (!dedupe
                || char_len(&text) <= MIN_DUPLICATE_LENGTH
                || char_len(&joined) > scan_cap
                || !joined.contains(&text))
        {
            let paragraph = dom.sub_element(body, "p");
            dom.set_text(paragraph, Some(text.clone()));
            if !joined.is_empty() {
                joined.push('\n');
            }
            joined.push_str(&text);
        }
    }
    (body, joined)
}

/// The body built from the texts, if it carries enough content.
fn attempt(dom: &mut Dom, texts: impl IntoIterator<Item = String>, dedupe: bool) -> Option<(Node, String, usize)> {
    let (body, text) = build_body(dom, texts, dedupe, DEDUPE_SCAN_CAP);
    let length = char_len(&text);
    (length > MIN_CONTENT_LENGTH).then_some((body, text, length))
}

fn collect_json_content(dom: &Dom, tree: Node) -> (Vec<String>, Vec<String>) {
    let mut bodies = Vec::new();
    let mut teasers = Vec::new();
    for script in dom.iter_tags(tree, &["script"]) {
        if dom.get(script, "type") != Some("application/ld+json") {
            continue;
        }
        let text = dom.text_or_empty(script);
        if !text.is_empty()
            && JSON_HOOKS.is_match(text)
            && let Some(value) = parse_lenient_json(text)
        {
            walk_json(Some(&value), &mut bodies, &mut teasers);
        }
    }
    bodies.extend(discourse_texts(dom, tree));
    (bodies, teasers)
}

const INTERFACE_MAX_TEXT: usize = 200;
const LABEL_MAX_TEXT: usize = 40;
const LABEL_STOP: &[&str] = &["article", "main", "body", "html"];
static MEDIA: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(".//img|.//picture|.//video|.//figure|.//iframe"));

fn spaced_len(dom: &Dom, node: Node) -> usize {
    char_len(&dom.text_content(node).split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Delete the interface controls: a toolbar or navigation is not the text of a page without its
/// body.
fn drop_interface(dom: &mut Dom, tree: Node) {
    for elem in BASELINE_INTERFACE_XPATH.select(dom, tree) {
        if dom.root(elem) != tree {
            continue;
        }
        let text = spaced_len(dom, elem);
        let links: usize = dom.iter_tags(elem, &["a"]).into_iter().map(|a| spaced_len(dom, a)).sum();
        if text as isize - links as isize <= INTERFACE_MAX_TEXT as isize {
            let parent = dom.parent(elem);
            let choice = dom.is(elem, "input") && dom.get_or_empty(elem, "type").to_lowercase() == "radio";
            delete_element(dom, elem, true);
            if !choice {
                drop_lone_label(dom, parent);
            }
        }
    }
}

/// A block left with only a short label once its controls are gone goes too, with each ancestor
/// holding nothing more.
fn drop_lone_label(dom: &mut Dom, start: Option<Node>) {
    let mut current = start;
    while let Some(elem) = current {
        if LABEL_STOP.contains(&dom.tag(elem)) {
            return;
        }
        if spaced_len(dom, elem) > LABEL_MAX_TEXT || !MEDIA.select(dom, elem).is_empty() {
            return;
        }
        let parent = dom.parent(elem);
        delete_element(dom, elem, false);
        current = parent;
    }
}

static TOP_ARTICLES: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(".//article[not(ancestor::article)]"));
const SCRAPED_TAGS: &[&str] = &["blockquote", "code", "p", "pre", "q", "quote"];

/// The baseline rescue on a copy of `tree`: a body with the text found, the text and its length.
/// The page's text by the simplest means: embedded JSON content (schema.org properties, Discourse
/// posts), article elements, text paragraphs, teaser descriptions, then the whole body's text,
/// the first that holds enough. A `<body>` of paragraphs in its own tree, the text and its length;
/// for no HTML, an empty body.
pub fn baseline(html: impl AsRef<[u8]>) -> (Dom, Node, String, usize) {
    let mut dom = Dom::new();
    let Some(tree) = load_html(&mut dom, &decode_file(html.as_ref(), None)) else {
        let body = dom.element("body");
        return (dom, body, String::new(), 0);
    };
    let (body, text, length) = baseline_tree(&mut dom, tree);
    (dom, body, text, length)
}

/// `baseline` on a tree, which stays as it is.
pub fn baseline_tree(dom: &mut Dom, source: Node) -> (Node, String, usize) {
    let tree = copy_clean_tree(dom, source);
    let (json_bodies, json_teasers) = collect_json_content(dom, tree);
    let rendered: Vec<String> = json_bodies.iter().map(|raw| render_text(raw)).collect();
    if let Some(result) = attempt(dom, rendered, true) {
        return result;
    }
    basic_cleaning(dom, tree);
    drop_interface(dom, tree);
    let article_texts: Vec<String> = TOP_ARTICLES
        .select(dom, tree)
        .into_iter()
        .map(|elem| block_text(dom, elem))
        .filter(|text| char_len(text) > MIN_CONTENT_LENGTH)
        .collect();
    if !article_texts.is_empty() {
        let longest = article_texts.iter().map(|text| char_len(text)).max().unwrap_or(0) as f64;
        let cutoff = longest / 5.0;
        let kept: Vec<String> = article_texts.into_iter().filter(|text| char_len(text) as f64 >= cutoff).collect();
        if let Some(result) = attempt(dom, kept, false) {
            return result;
        }
    }
    let paragraphs: Vec<Node> = dom
        .iter_tags(tree, SCRAPED_TAGS)
        .into_iter()
        .filter(|element| !dom.has_ancestor(*element, |tag| SCRAPED_TAGS.contains(&tag)))
        .collect();
    let texts: Vec<String> = paragraphs.into_iter().map(|element| block_text(dom, element)).collect();
    if let Some(result) = attempt(dom, texts, true) {
        return result;
    }
    let teasers: Vec<String> = json_teasers.iter().map(|raw| render_text(raw)).collect();
    let teaser = attempt(dom, teasers, true);
    let postbody = dom.element("body");
    if let Some(body) = dom.iter_tags(tree, &["body"]).into_iter().find(|body| *body != tree) {
        let lines: Vec<String> = dom.itertext(body).into_iter().map(trim).filter(|line| !line.is_empty()).collect();
        let text = remove_control_characters(&lines.join("\n"));
        let paragraph = dom.sub_element(postbody, "p");
        dom.set_text(paragraph, Some(text.clone()));
        let length = char_len(&text);
        if teaser.as_ref().is_none_or(|(_, _, teaser_len)| length >= *teaser_len) {
            return (postbody, text, length);
        }
    }
    teaser.unwrap_or((postbody, String::new(), 0))
}

const BLOCK_ELEMS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "br",
    "dd",
    "div",
    "dl",
    "dt",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "td",
    "th",
    "tr",
    "ul",
];

/// The page's text with word boundaries kept at block tags, from the copy of `tree`'s body
/// html2txt() measures (cleaned when `clean`).
/// The text of a page's body, block boundaries spaced; with `clean`, without what is no text
/// (scripts, styles, navigation...). Empty for no HTML and for a document without a body (a feed).
pub fn html2txt(html: impl AsRef<[u8]>, clean: bool) -> String {
    let mut dom = Dom::new();
    let Some(tree) = load_html(&mut dom, &decode_file(html.as_ref(), None)) else { return String::new() };
    if !dom.iter_tags(tree, &["body"]).into_iter().any(|body| body != tree) {
        return String::new();
    }
    html2txt_tree(&mut dom, tree, clean)
}

/// `html2txt` on a tree, which stays as it is; a tree without a body is itself the content.
pub fn html2txt_tree(dom: &mut Dom, tree: Node, clean: bool) -> String {
    let copy = copy_clean_tree(dom, tree);
    let body = dom.iter_tags(copy, &["body"]).into_iter().find(|body| *body != copy).unwrap_or(copy);
    let body = if clean { basic_cleaning(dom, body) } else { body };
    spaced_text(dom, body)
}

/// text_content() with word boundaries at block tags, on a copy of `element`.
/// A sentence end glued to the capital of the next: paragraphs a CMS joined without a separator.
static GLUED_SENTENCES: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled("(?<=[a-z0-9][.!?])(?=[A-Z][a-z])|(?<=[a-z0-9][.!?][\"”’)])(?=[A-Z][a-z])"));

static VALUE_SCRIPTS: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(".//script|.//style|.//noscript|.//template"));

/// An HTML character reference, left by a value escaped twice ("&amp;nbsp;" is "&nbsp;" once read).
static ENTITY: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"&(?:[a-zA-Z][a-zA-Z0-9]{1,31}|#[0-9]{1,7}|#[xX][0-9a-fA-F]{1,6});"));

/// The paragraphs of an embedded-JSON text value: its block elements when it carries markup, else
/// its lines. A value of one line whose sentences touch ("equipment.The firm") is a text whose
/// paragraph breaks were dropped: it comes apart at those joins. A value that is itself a JSON
/// string (quoted, with escaped newlines and closing tags) is read once more, and one whose
/// character references were escaped twice is unescaped twice. Scripts and styles in the markup are
/// left out.
pub fn json_paragraphs(raw: &str) -> Vec<String> {
    let mut raw = raw.trim().to_owned();
    if raw.len() > 1
        && raw.starts_with('"')
        && raw.ends_with('"')
        && let Some(Value::String(decoded)) = parse_lenient_json(&raw)
    {
        raw = decoded;
    }
    let mut raw = unescape_html(&raw);
    if ENTITY.is_match(&raw) {
        raw = unescape_html(&raw);
    }
    let mut raw = remove_control_characters(&raw);
    if HTML_MARKUP.is_match(&raw) {
        let mut dom = Dom::new();
        if let Some(root) = load_html(&mut dom, &format!("<html><body>{raw}</body></html>"))
            && let Some(body) = dom.children(root).iter().copied().find(|child| dom.is(*child, "body"))
        {
            // a script's or a style's text is no part of the value's prose
            for elem in VALUE_SCRIPTS.select(&dom, body) {
                delete_element(&mut dom, elem, true);
            }
            for elem in dom.iter_tags(body, BLOCK_ELEMS) {
                let text = format!("\n{}", dom.text(elem).unwrap_or_default());
                dom.set_text(elem, Some(text));
                let tail = format!("\n{}", dom.tail(elem).unwrap_or_default());
                dom.set_tail(elem, Some(tail));
            }
            raw = dom.text_content(body);
        }
    }
    let lines: Vec<String> = split_lines(&raw).into_iter().map(trim).filter(|line| !line.is_empty()).collect();
    if lines.len() == 1 {
        return GLUED_SENTENCES.split(&lines[0]).into_iter().map(trim).filter(|part| !part.is_empty()).collect();
    }
    lines
}

pub fn block_text(dom: &mut Dom, element: Node) -> String {
    let copy = dom.deep_copy(element);
    spaced_text(dom, copy)
}

fn spaced_text(dom: &mut Dom, element: Node) -> String {
    for elem in dom.iter_tags(element, BLOCK_ELEMS) {
        let text = match dom.text(elem).filter(|text| !text.is_empty()) {
            Some(text) => format!(" {}", remove_control_characters(text)),
            None => " ".to_owned(),
        };
        dom.set_text(elem, Some(text));
        let tail = match dom.tail(elem).filter(|tail| !tail.is_empty()) {
            Some(tail) => format!(" {}", remove_control_characters(tail)),
            None => " ".to_owned(),
        };
        dom.set_tail(elem, Some(tail));
    }
    dom.text_content(element).split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests;
