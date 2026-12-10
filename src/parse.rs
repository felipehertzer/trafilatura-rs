//! HTML into the element tree: html5ever's HTML parser, comments and processing instructions left
//! out, names lower-cased.
//!
//! A `<noscript>` holds elements, as the extraction expects, and one in `<head>` does not end the
//! head: the page is parsed with scripting on, where a `<noscript>` holds its markup as text, and
//! that markup is then parsed as a fragment of its own.

use std::sync::LazyLock;

use html5ever::tendril::TendrilSink;
use html5ever::{ParseOpts, QualName, local_name, ns, parse_document, parse_fragment, tree_builder::TreeBuilderOpts};
use regex::Regex;
use scraper::{Html, HtmlTreeSink};

use crate::tree::{Dom, Node};

/// Characters an XML document cannot hold: the C0 controls other than tab, newline and carriage
/// return, and U+FFFE and U+FFFF.
fn is_invalid_xml_char(ch: char) -> bool {
    matches!(ch, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')
}

/// A numeric character reference, its closing semicolon optional.
static CHARREF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"&#(?:([0-9]+)|[xX]([0-9a-fA-F]+));?").expect("a valid pattern"));

/// The page without characters an XML tree cannot hold, nor numeric references to them.
pub fn repair(html: &str) -> String {
    let cleaned: String = if html.chars().any(is_invalid_xml_char) {
        html.chars().filter(|ch| !is_invalid_xml_char(*ch)).collect()
    } else {
        html.to_owned()
    };
    if !cleaned.contains("&#") {
        return cleaned;
    }
    let mut out = String::with_capacity(cleaned.len());
    let mut last = 0;
    for found in CHARREF.captures_iter(&cleaned) {
        let (digits, radix) = match (found.get(1), found.get(2)) {
            (Some(decimal), _) => (decimal.as_str(), 10),
            (_, Some(hex)) => (hex.as_str(), 16),
            _ => continue,
        };
        let invalid = u32::from_str_radix(digits.trim_start_matches('0'), radix).map_or_else(
            |_| digits.trim_start_matches('0').is_empty(),
            |code| char::from_u32(code).is_some_and(is_invalid_xml_char),
        );
        if invalid {
            let whole = found.get(0).expect("the match");
            out.push_str(&cleaned[last..whole.start()]);
            last = whole.end();
        }
    }
    out.push_str(&cleaned[last..]);
    out
}

/// The page's tree: its `<html>` element in `dom`. None when the input is no HTML document: one
/// without "html" in its first 50 characters that holds fewer than two elements of its own (the
/// parser's implied `<head>` and `<body>` aside), such as a single block.
pub fn load_html(dom: &mut Dom, html: &str) -> Option<Node> {
    let beginning: String = html.chars().take(50).collect::<String>().to_lowercase();
    let dubious = !beginning.contains("html");
    let cleaned = repair(html);
    let options = ParseOpts {
        tree_builder: TreeBuilderOpts { scripting_enabled: true, ..TreeBuilderOpts::default() },
        ..ParseOpts::default()
    };
    let parsed: Html = parse_document(HtmlTreeSink::new(Html::new_document()), options).one(cleaned);
    let document = parsed.tree.root();
    let html_element = document.children().find(|child| child.value().is_element())?;
    let root = convert(dom, html_element);
    if dubious {
        let own: usize = dom.children(root).iter().map(|child| dom.len(*child)).sum();
        if own < 2 {
            return None;
        }
    }
    Some(root)
}

/// A name as the tree keeps it: lower-cased, with its prefix if it has one (`xlink:href`).
fn name(qual: &html5ever::QualName) -> String {
    match &qual.prefix {
        Some(prefix) => format!("{}:{}", prefix, qual.local).to_lowercase(),
        None => qual.local.to_lowercase(),
    }
}

fn convert(dom: &mut Dom, source: ego_tree::NodeRef<'_, scraper::Node>) -> Node {
    let scraper::Node::Element(element) = source.value() else { unreachable!("an element") };
    let tag = name(&element.name);
    let node = dom.element(&tag);
    let mut attrs: Vec<(String, String)> = Vec::with_capacity(element.attrs.len());
    for (key, value) in element.attrs.iter() {
        let key = name(key);
        if !attrs.iter().any(|(existing, _)| *existing == key) {
            attrs.push((key, value.to_string()));
        }
    }
    dom.set_attrs(node, attrs);
    if tag == "noscript" && source.children().all(|child| child.value().is_text()) {
        let markup: String =
            source.children().filter_map(|child| child.value().as_text().map(|text| text.to_string())).collect();
        let fragment = parse_noscript(&markup);
        if let Some(holder) = fragment.tree.root().children().find(|child| child.value().is_element()) {
            append_children(dom, node, holder);
        }
        return node;
    }
    append_children(dom, node, source);
    node
}

/// The markup a `<noscript>` holds, parsed as the content of an element of the body.
fn parse_noscript(markup: &str) -> Html {
    let options = ParseOpts {
        tree_builder: TreeBuilderOpts { scripting_enabled: false, ..TreeBuilderOpts::default() },
        ..ParseOpts::default()
    };
    let context = QualName::new(None, ns!(html), local_name!("div"));
    parse_fragment(HtmlTreeSink::new(Html::new_fragment()), options, context, Vec::new(), false).one(markup)
}

/// The children of `source` appended to `node`: elements converted, text as the text of `node`
/// or the tail of the element before it.
fn append_children(dom: &mut Dom, node: Node, source: ego_tree::NodeRef<'_, scraper::Node>) {
    let mut last: Option<Node> = None;
    for child in source.children() {
        match child.value() {
            scraper::Node::Element(_) => {
                let converted = convert(dom, child);
                dom.append(node, converted);
                last = Some(converted);
            }
            scraper::Node::Text(text) => match last {
                Some(previous) => {
                    let joined = format!("{}{}", dom.tail_or_empty(previous), &**text);
                    dom.set_tail(previous, Some(joined));
                }
                None => {
                    let joined = format!("{}{}", dom.text_or_empty(node), &**text);
                    dom.set_text(node, Some(joined));
                }
            },
            // Template contents, comments, processing instructions and doctypes are left out.
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
