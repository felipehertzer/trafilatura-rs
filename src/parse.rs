//! HTML into the element tree: html5ever's HTML parser, comments and processing instructions left
//! out, names lower-cased.
//!
//! A `<noscript>` holds elements, as the extraction expects, and libxml2's tree of it is the one to
//! match: one in `<head>` does not end the head, so the page is parsed with scripting on, where a
//! `<noscript>` holds its markup as text, then parsed as a fragment of its own; one in the body
//! is parsed in place, its markup open until its elements close as anywhere else, so its tags
//! reach the tree builder under a name of their own (`NOSCRIPT_IN_BODY`).
//!
//! A `<select>` holds its options only, as libxml2 and HTML before 2025 parse it: other tags in
//! it are left out (with the newer rules an unclosed `<a>` in an option reopens around the rest of
//! the page).

use std::cell::Cell;
use std::sync::LazyLock;

use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tokenizer::{BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};
use html5ever::tree_builder::{TreeBuilder, TreeSink};
use html5ever::{
    LocalName, ParseOpts, QualName, TokenizerResult, local_name, ns, parse_fragment, tree_builder::TreeBuilderOpts,
};
use regex::Regex;
use scraper::{Html, HtmlTreeSink};

use crate::tree::{Dom, Node};

/// Characters an XML document cannot hold: the C0 controls other than tab, newline and carriage
/// return, and U+FFFE and U+FFFF.
pub(crate) fn is_invalid_xml_char(ch: char) -> bool {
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

/// A first line's doctype that holds a slash (an XHTML doctype with its URL): left out, as libxml2
/// mishandles it.
static SLASHED_DOCTYPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^< ?! ?DOCTYPE[^>]*/[^<>]*>").expect("a valid pattern"));

/// Markup that is a whole page: it opens with `<html` or a doctype.
static WHOLE_PAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[\s\x1C-\x1F]*<(?:html|!doctype)").expect("a valid pattern"));

/// The block-level elements, by which a fragment's container is a `div` or a `span`.
pub const BLOCK_TAGS: &[&str] = &[
    "address",
    "blockquote",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "del",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "ins",
    "isindex",
    "legend",
    "li",
    "menu",
    "noscript",
    "ol",
    "optgroup",
    "option",
    "p",
    "pre",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

/// The page's tree, or None when the input is no HTML document: one without "html" in its first
/// 50 characters whose tree holds fewer than two elements of its own, such as a single block.
///
/// The tree is the one the extraction was written against: the `<html>` element of a whole page
/// (or of one with head content); for a fragment, its lone element, or else its content in a
/// `div` (a `span` without blocks). The characters an XML tree cannot hold are left out.
pub fn load_html(dom: &mut Dom, html: &str) -> Option<Node> {
    let beginning: String = html.chars().take(50).collect::<String>().to_lowercase();
    let dubious = !beginning.contains("html");
    let mut cleaned = repair(html);
    if beginning.contains("doctype") {
        let (first, rest) =
            cleaned.split_once('\n').map_or((cleaned.as_str(), None), |(first, rest)| (first, Some(rest)));
        let first = SLASHED_DOCTYPE.replace(first, "").into_owned();
        cleaned = match rest {
            Some(rest) => format!("{first}\n{rest}"),
            None => format!("{first}\n"),
        };
    }
    let tree = fromstring(dom, &cleaned)?;
    if dubious && dom.len(tree) < 2 {
        return None;
    }
    Some(tree)
}

/// Markup as a tree: the `<html>` element of a whole page (or of one with head content); for a
/// fragment, its lone element, or else its content in a `div` (a `span` without blocks).
pub fn fromstring(dom: &mut Dom, markup: &str) -> Option<Node> {
    let whole_page = WHOLE_PAGE.is_match(markup);
    let (parsed, head_made) = parse_page(markup);
    let document = parsed.tree.root();
    let html_element = document.children().find(|child| child.value().is_element())?;
    let root = convert(dom, html_element);
    // A head is made by head content only (the parser implies an empty one).
    if !head_made
        && let Some(head) = dom.children(root).iter().copied().find(|child| dom.is(*child, "head"))
        && dom.is_empty(head)
        && dom.text(head).is_none_or(str::is_empty)
    {
        dom.detach(head);
    }
    if whole_page || head_made {
        return Some(root);
    }
    match dom.children(root).iter().copied().find(|child| dom.is(*child, "body")) {
        Some(body) => Some(fragment_root(dom, body)),
        None => Some(root),
    }
}

/// The root of a fragment parsed into `container`: its lone element when no text is around it,
/// else the container as a `div` (a `span` without block elements).
pub fn fragment_root(dom: &mut Dom, container: Node) -> Node {
    let blank = |text: Option<&str>| text.is_none_or(|text| text.trim().is_empty());
    if dom.len(container) == 1
        && blank(dom.text(container))
        && blank(dom.children(container).last().and_then(|last| dom.tail(*last)))
    {
        return dom.children(container)[0];
    }
    let block = dom.iter(container).into_iter().any(|elem| BLOCK_TAGS.contains(&dom.tag(elem)));
    dom.set_tag(container, if block { "div" } else { "span" });
    container
}

/// A copy of a tree given by a caller, without the characters an XML tree cannot hold.
pub fn copy_clean_tree(dom: &mut Dom, tree: Node) -> Node {
    let copy = dom.deep_copy(tree);
    dom.set_tail(copy, None);
    for elem in dom.iter(copy) {
        for tail in [false, true] {
            let value = if tail { dom.tail(elem) } else { dom.text(elem) };
            if let Some(value) = value.filter(|value| value.chars().any(is_invalid_xml_char)) {
                let cleaned: String = value.chars().filter(|ch| !is_invalid_xml_char(*ch)).collect();
                if tail {
                    dom.set_tail(elem, Some(cleaned));
                } else {
                    dom.set_text(elem, Some(cleaned));
                }
            }
        }
    }
    copy
}

/// Text from bytes: UTF-8, else each invalid sequence as U+FFFD.
pub fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The name a `<noscript>` of the body reaches the tree builder under, so that its markup parses
/// as elements in place: the tree builder, with scripting on, would take it as text.
const NOSCRIPT_IN_BODY: &str = "trafilatura-noscript";

/// Where the tokens are, for the `<noscript>` tags.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// In the head (or before it).
    Head,
    /// In the text of an element of the head, until its end tag (a `<noscript>`, a `<script>`).
    HeadText,
    /// Past the head.
    Body,
}

/// The tree builder, its `<noscript>` tags renamed past the head, and only the tags a `<select>`
/// holds kept in one.
struct NoscriptTags<Sink: TreeSink> {
    builder: TreeBuilder<Sink::Handle, Sink>,
    place: Cell<Place>,
    raw_text_of: Cell<Option<LocalName>>,
    in_select: Cell<bool>,
    /// Whether head content came, which makes the head of the page (as libxml2 makes it).
    head_made: Cell<bool>,
}

/// The tags that make a head.
const HEAD_MAKING_TAGS: &[&str] = &["head", "title", "meta", "link", "style", "script", "base"];

/// The tags a `<select>` keeps; the last three close it.
const SELECT_TAGS: &[&str] =
    &["option", "optgroup", "hr", "select", "script", "template", "input", "keygen", "textarea"];

/// The start tags the head holds; any other one ends it.
const HEAD_TAGS: &[&str] = &[
    "html", "head", "title", "base", "basefont", "bgsound", "link", "meta", "noframes", "noscript", "script", "style",
    "template",
];

impl<Sink: TreeSink> TokenSink for NoscriptTags<Sink> {
    type Handle = Sink::Handle;

    fn process_token(&self, token: Token, line_number: u64) -> TokenSinkResult<Self::Handle> {
        if let Token::TagToken(tag) = &token
            && self.left_out_of_select(tag)
        {
            return TokenSinkResult::Continue;
        }
        let token = match (self.place.get(), token) {
            (Place::HeadText, Token::TagToken(tag)) if tag.kind == TagKind::EndTag => {
                let raw_text_of = self.raw_text_of.take();
                if raw_text_of.as_ref() == Some(&tag.name) {
                    self.place.set(Place::Head);
                } else {
                    self.raw_text_of.set(raw_text_of);
                }
                Token::TagToken(tag)
            }
            (Place::Head, Token::TagToken(tag)) => {
                let ends_head = match tag.kind {
                    TagKind::StartTag => !HEAD_TAGS.contains(&&*tag.name),
                    TagKind::EndTag => matches!(&*tag.name, "head" | "body" | "html" | "br"),
                };
                if ends_head {
                    self.place.set(Place::Body);
                    return self.builder.process_token(renamed(Token::TagToken(tag)), line_number);
                }
                let name = tag.name.clone();
                if tag.kind == TagKind::StartTag && HEAD_MAKING_TAGS.contains(&&*name) {
                    self.head_made.set(true);
                }
                let result = self.builder.process_token(Token::TagToken(tag), line_number);
                if matches!(result, TokenSinkResult::RawData(_)) {
                    self.place.set(Place::HeadText);
                    self.raw_text_of.set(Some(name));
                }
                return result;
            }
            (Place::Head, Token::CharacterTokens(text)) => {
                if !text.chars().all(|ch| matches!(ch, '\t' | '\n' | '\x0c' | '\r' | ' ')) {
                    self.place.set(Place::Body);
                }
                Token::CharacterTokens(text)
            }
            (Place::Body, token) => renamed(token),
            (_, token) => token,
        };
        self.builder.process_token(token, line_number)
    }

    fn end(&self) {
        self.builder.end();
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.builder.adjusted_current_node_present_but_not_in_html_namespace()
    }
}

impl<Sink: TreeSink> NoscriptTags<Sink> {
    /// Whether the tag is one to leave out, in a `<select>`; follows whether one is open.
    fn left_out_of_select(&self, tag: &html5ever::tokenizer::Tag) -> bool {
        let name = &*tag.name;
        if !self.in_select.get() {
            if tag.kind == TagKind::StartTag && name == "select" && !tag.self_closing {
                self.in_select.set(true);
            }
            return false;
        }
        if !SELECT_TAGS.contains(&name) {
            return true;
        }
        if name == "select" || (tag.kind == TagKind::StartTag && matches!(name, "input" | "keygen" | "textarea")) {
            self.in_select.set(false);
        }
        false
    }
}

/// A `<noscript>` tag under the name of its own.
fn renamed(token: Token) -> Token {
    match token {
        Token::TagToken(mut tag) if &*tag.name == "noscript" => {
            tag.name = LocalName::from(NOSCRIPT_IN_BODY);
            Token::TagToken(tag)
        }
        other => other,
    }
}

/// The page's document, and whether head content made its head.
fn parse_page(html: &str) -> (Html, bool) {
    let options = TreeBuilderOpts { scripting_enabled: true, ..TreeBuilderOpts::default() };
    let sink = NoscriptTags {
        builder: TreeBuilder::new(HtmlTreeSink::new(Html::new_document()), options),
        place: Cell::new(Place::Head),
        raw_text_of: Cell::new(None),
        in_select: Cell::new(false),
        head_made: Cell::new(false),
    };
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(html));
    while !matches!(tokenizer.feed(&input), TokenizerResult::Done) {}
    tokenizer.end();
    let head_made = tokenizer.sink.head_made.get();
    (tokenizer.sink.builder.sink.finish(), head_made)
}

/// A name as the tree keeps it: lower-cased, with its prefix if it has one (`xlink:href`).
fn name(qual: &html5ever::QualName) -> String {
    match &qual.prefix {
        Some(prefix) if !prefix.is_empty() => format!("{}:{}", prefix, qual.local).to_lowercase(),
        _ => qual.local.to_lowercase(),
    }
}

fn convert(dom: &mut Dom, source: ego_tree::NodeRef<'_, scraper::Node>) -> Node {
    let scraper::Node::Element(element) = source.value() else { unreachable!("an element") };
    let tag = name(&element.name);
    let node = dom.element(if tag == NOSCRIPT_IN_BODY { "noscript" } else { &tag });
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
            // A template's content (html5ever keeps it apart) is its children, as in libxml2's tree.
            scraper::Node::Fragment => append_children(dom, node, child),
            // Comments, processing instructions and doctypes are left out.
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
