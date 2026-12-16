//! HTML into the element tree the extraction was written against: the tree libxml2's HTML parser
//! (2.14, through lxml 6.2) builds. The markup is read by html5ever's tokenizer (libxml2 2.14 reads
//! it by the same WHATWG rules); the elements are nested by libxml2's rules (see `Builder`), not
//! HTML5's: no foster parenting, no reopened formatting elements, a `<div>` stays inside a `<p>`
//! when another element is open in between. Comments and processing instructions are left out,
//! names lower-cased.

use std::cell::RefCell;
use std::sync::LazyLock;

use html5ever::TokenizerResult;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};
use regex::Regex;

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
/// `div` (a `span` without blocks); a whole page after leading content (PHP warnings) is restored.
/// The characters an XML tree cannot hold are left out, the elements the parser left in the head
/// that are no head content move to the body, and the head metadata it left in the body (after an
/// element that closed the head early) moves back to the head.
pub fn load_html(dom: &mut Dom, html: &str) -> Option<Node> {
    let beginning: String = html.chars().take(50).collect::<String>().to_lowercase();
    let dubious = is_dubious_html(&beginning);
    let cleaned = repair_faulty_html(html, &beginning);
    let mut tree = fromstring(dom, &cleaned)?;
    if dubious && dom.len(tree) < 2 {
        return None;
    }
    // content before <html> (e.g. PHP warnings) parses as a fragment: the page restored
    if let Some(parent) = dom.parent(tree).filter(|parent| dom.is(*parent, "html")) {
        dom.set_tag(tree, "body");
        tree = parent;
    }
    relocate_head_content(dom, tree);
    restore_head_metadata(dom, tree);
    Some(tree)
}

/// The elements that belong in the head: HTML's metadata content and the containers a parser may
/// leave there.
const HEAD_CONTENT_TAGS: &[&str] = &["base", "link", "meta", "noscript", "script", "style", "template", "title"];

/// The elements of the head that are no head content (the parser keeps the head open over HTML5's
/// sections, so a page without a `<head>` tag may have its article there) moved, with their
/// tails, to the front of the body, made when there is none. The body's leading text followed them
/// in the page, so it goes after them.
fn relocate_head_content(dom: &mut Dom, tree: Node) {
    let Some(head) = dom.children(tree).iter().copied().find(|child| dom.is(*child, "head")) else { return };
    let moved: Vec<Node> =
        dom.children(head).iter().copied().filter(|child| !HEAD_CONTENT_TAGS.contains(&dom.tag(*child))).collect();
    let Some(&last) = moved.last() else { return };
    let body = match dom.children(tree).iter().copied().find(|child| dom.is(*child, "body")) {
        Some(body) => body,
        None => {
            let body = dom.element("body");
            dom.append(tree, body);
            body
        }
    };
    if let Some(text) = dom.text(body).map(str::to_owned) {
        let joined = format!("{}{text}", dom.tail_or_empty(last));
        dom.set_tail(last, Some(joined));
        dom.set_text(body, None);
    }
    for (index, child) in moved.into_iter().enumerate() {
        dom.detach(child);
        dom.insert(body, index, child);
    }
}

/// Whether a child of the body is head metadata: a title, a base, a meta element with content or a
/// canonical or alternate link, unless it is microdata (itemprop).
fn is_head_metadata(dom: &Dom, child: Node) -> bool {
    if dom.has(child, "itemprop") {
        return false;
    }
    match dom.tag(child) {
        "link" => matches!(dom.get(child, "rel"), Some("canonical" | "alternate")),
        "base" | "title" => true,
        "meta" => dom.has(child, "content"),
        _ => false,
    }
}

/// The head metadata left in the body moved back to the head, in document order: an element that
/// closes the head early (a tracking pixel, a span) leaves the title, base, meta and canonical or
/// alternate links after it in the body. Their tails stay in the body.
fn restore_head_metadata(dom: &mut Dom, tree: Node) {
    let Some(body) = dom.children(tree).iter().copied().find(|child| dom.is(*child, "body")) else { return };
    let moved: Vec<Node> = dom.children(body).iter().copied().filter(|child| is_head_metadata(dom, *child)).collect();
    if moved.is_empty() {
        return;
    }
    let head = match dom.children(tree).iter().copied().find(|child| dom.is(*child, "head")) {
        Some(head) => head,
        None => {
            let head = dom.element("head");
            dom.insert(tree, 0, head);
            head
        }
    };
    for child in moved {
        if let Some(tail) = dom.tail(child).filter(|tail| !tail.is_empty()).map(str::to_owned) {
            match dom.previous(child) {
                Some(previous) => {
                    let joined = format!("{}{tail}", dom.tail_or_empty(previous));
                    dom.set_tail(previous, Some(joined));
                }
                None => {
                    let joined = format!("{}{tail}", dom.text_or_empty(body));
                    dom.set_text(body, Some(joined));
                }
            }
            dom.set_tail(child, None);
        }
        dom.detach(child);
        dom.append(head, child);
    }
}

/// Whether the beginning of a page (its first 50 characters, lower-cased) shows no HTML.
pub fn is_dubious_html(beginning: &str) -> bool {
    !beginning.contains("html")
}

/// A self-closing `<html/>` tag.
static FAULTY_HTML: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(<html.*?)\s*/>").expect("a valid pattern"));

/// The page repaired for the parser: without the characters an XML tree cannot hold nor numeric
/// references to them, its first line's doctype left out when it holds a slash (`beginning` is
/// the page's first 50 characters, lower-cased), and a self-closing `<html/>` in its first four
/// lines opened.
pub fn repair_faulty_html(html: &str, beginning: &str) -> String {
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
    let start: String = cleaned.chars().take(4096).collect();
    if crate::utils::split_lines(&start).iter().take(4).any(|line| line.contains("<html") && line.ends_with("/>")) {
        cleaned = FAULTY_HTML.replace(&cleaned, "$1>").into_owned();
    }
    cleaned
}

/// Markup as a tree: the `<html>` element of a whole page (or of one with a head); for a fragment,
/// its lone element, or else its content in a `div` (a `span` without blocks). Several bodies of a
/// fragment are joined into the first.
pub fn fromstring(dom: &mut Dom, markup: &str) -> Option<Node> {
    let root = build(dom, markup)?;
    if WHOLE_PAGE.is_match(markup) {
        return Some(root);
    }
    let bodies: Vec<Node> = dom.children(root).iter().copied().filter(|child| dom.is(*child, "body")).collect();
    if let Some((&body, others)) = bodies.split_first() {
        for &other in others {
            if let Some(text) = dom.text(other).map(str::to_owned) {
                match dom.last_child(body) {
                    Some(last) => {
                        let joined = format!("{}{text}", dom.tail_or_empty(last));
                        dom.set_tail(last, Some(joined));
                    }
                    None => {
                        let joined = format!("{}{text}", dom.text_or_empty(body));
                        dom.set_text(body, Some(joined));
                    }
                }
            }
            for child in dom.children(other).to_vec() {
                dom.append(body, child);
            }
            dom.drop_tree(other);
        }
    }
    if dom.children(root).iter().any(|child| dom.is(*child, "head")) {
        return Some(root);
    }
    match bodies.first() {
        Some(&body) => Some(fragment_root(dom, body)),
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

/// The start tags that close the current element (libxml2's HTML rules, as measured on lxml 6.2's
/// libxml2 2.14): each tag, with the elements it closes when one of them is the current node.
const CLOSED_BY: &[(&str, &[&str])] = &[
    ("a", &["a"]),
    ("address", &["p", "ul"]),
    ("blockquote", &["p"]),
    ("caption", &["p"]),
    ("center", &["b", "font", "i", "p"]),
    ("col", &["caption", "p"]),
    ("colgroup", &["caption", "colgroup", "p"]),
    ("dd", &["address", "dir", "dt", "listing", "menu", "p", "pre"]),
    ("dir", &["p"]),
    ("div", &["p"]),
    ("dl", &["address", "dir", "dt", "listing", "menu", "p", "pre"]),
    ("dt", &["address", "dd", "dir", "listing", "menu", "p", "pre"]),
    ("fieldset", &["a", "h1", "h2", "h3", "h4", "h5", "h6", "legend", "listing", "p", "pre"]),
    (
        "form",
        &[
            "address", "dir", "dl", "form", "h1", "h2", "h3", "h4", "h5", "h6", "listing", "menu", "ol", "p", "pre",
            "ul",
        ],
    ),
    ("h1", &["p"]),
    ("h2", &["p"]),
    ("h3", &["p"]),
    ("h4", &["p"]),
    ("h5", &["p"]),
    ("h6", &["p"]),
    ("hr", &["p"]),
    ("li", &["address", "dl", "h1", "h2", "h3", "h4", "h5", "h6", "li", "listing", "p", "pre"]),
    ("listing", &["p"]),
    ("menu", &["p", "ul"]),
    ("ol", &["p"]),
    ("optgroup", &["option"]),
    ("option", &["option"]),
    ("p", &["b", "big", "h1", "h2", "h3", "h4", "h5", "h6", "i", "p", "s", "small", "strike", "tt", "u"]),
    ("pre", &["p", "ul"]),
    ("table", &["a", "h1", "h2", "h3", "h4", "h5", "h6", "listing", "p", "pre"]),
    ("tbody", &["caption", "colgroup", "p", "tbody", "td", "tfoot", "th", "thead", "tr"]),
    ("td", &["a", "b", "font", "i", "p", "span", "td", "th", "u"]),
    ("tfoot", &["caption", "colgroup", "p", "tbody", "td", "th", "thead", "tr"]),
    ("th", &["a", "b", "font", "i", "p", "span", "td", "th", "u"]),
    ("thead", &["caption", "colgroup"]),
    ("title", &["p"]),
    ("tr", &["caption", "colgroup", "p", "td", "th", "tr"]),
    ("ul", &["address", "dir", "listing", "menu", "p", "pre"]),
    ("xmp", &["p"]),
];

/// Whether a start tag closes the current element.
fn closes(new: &str, current: &str) -> bool {
    CLOSED_BY.iter().any(|(tag, closed)| *tag == new && closed.contains(&current))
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

/// The elements libxml2's HTML parser closes at once: HTML 4's empty elements.
const VOID_TAGS: &[&str] =
    &["area", "base", "basefont", "br", "col", "frame", "hr", "img", "input", "isindex", "link", "meta", "param"];

/// The start tags that close an open head: the elements of HTML 4's body (as measured on lxml 6.2's
/// libxml2 2.14). Any other element, HTML5's included, goes into the head.
const CLOSES_HEAD: &[&str] = &[
    "a",
    "abbr",
    "acronym",
    "address",
    "b",
    "bdo",
    "big",
    "blockquote",
    "body",
    "br",
    "center",
    "cite",
    "code",
    "dd",
    "dfn",
    "dir",
    "div",
    "dl",
    "dt",
    "em",
    "fieldset",
    "font",
    "form",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "i",
    "iframe",
    "img",
    "kbd",
    "li",
    "listing",
    "map",
    "menu",
    "ol",
    "p",
    "pre",
    "q",
    "s",
    "samp",
    "small",
    "span",
    "strike",
    "strong",
    "sub",
    "sup",
    "table",
    "tt",
    "u",
    "ul",
    "var",
    "xmp",
];

/// The elements a page's first ones imply a head for, when no head came yet.
const IMPLY_HEAD: &[&str] = &["base", "link", "meta", "script", "style", "title"];

/// How strongly an element resists an end tag that is not its own: an end tag closes the elements
/// above its own only when none of them ranks higher than it.
fn end_priority(tag: &str) -> u8 {
    match tag {
        "div" => 150,
        "td" | "th" => 160,
        "tr" => 170,
        "thead" | "tbody" | "tfoot" => 180,
        "table" => 190,
        "head" | "body" => 200,
        "html" => 220,
        _ => 100,
    }
}

/// Whether a start tag closes the current element (the head included).
fn closes_current(new: &str, current: &str) -> bool {
    if current == "head" {
        return CLOSES_HEAD.contains(&new);
    }
    closes(new, current)
}

/// How far the page got: libxml2 implies a head before any head was seen, a body before any body.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Seen {
    Nothing,
    Head,
    Body,
}

/// The tree libxml2's HTML parser builds of the tokens: a start tag first closes the current
/// elements it ends by HTML 4's rules (a `<p>` the paragraph, a `<td>` the cell) and implies the
/// `html`, `head` and `body` elements it needs; an `<html>`, `<head>` or `<body>` tag inside
/// one is dropped, and so is the end tag that matches it; an end tag closes its element and the
/// ones inside it unless one of them ranks higher (a `</li>` leaves an open `<div>`); an element
/// written `<x/>` closes at once; text in the head ends it. What follows the end of the first
/// `<html>` element builds another one, left aside. A page nested deeper than [`MAX_DEPTH`] is
/// read up to there.
struct Builder<'a> {
    dom: RefCell<&'a mut Dom>,
    state: RefCell<BuildState>,
}

struct BuildState {
    open: Vec<Node>,
    tags: Vec<String>,
    root: Option<Node>,
    seen: Seen,
    /// Dropped `html`, `head` and `body` start tags: as many of their end tags are dropped too.
    depth: usize,
    /// The characters since the last tag or comment.
    text: String,
    /// Whether the page went too deep: the rest of it is not read.
    halted: bool,
}

/// The most elements open at once: a start tag that would open one more stops the parsing, the
/// tree built so far kept (libxml2's limit without its "huge" option).
const MAX_DEPTH: usize = 256;

impl Builder<'_> {
    fn push(&self, tag: &str, attrs: Vec<(String, String)>) {
        let mut dom = self.dom.borrow_mut();
        let mut state = self.state.borrow_mut();
        let node = dom.element(tag);
        dom.set_attrs(node, attrs);
        match state.open.last() {
            Some(parent) => dom.append(*parent, node),
            None if state.root.is_none() => state.root = Some(node),
            None => {}
        }
        if tag == "head" && state.seen < Seen::Head {
            state.seen = Seen::Head;
        }
        if tag == "body" {
            state.seen = Seen::Body;
        }
        state.open.push(node);
        state.tags.push(tag.to_owned());
    }

    fn pop(&self) {
        let mut state = self.state.borrow_mut();
        state.open.pop();
        state.tags.pop();
    }

    /// Whether the current element's tag (None outside any element) passes the test.
    fn current_is(&self, test: impl FnOnce(Option<&str>) -> bool) -> bool {
        test(self.state.borrow().tags.last().map(String::as_str))
    }

    /// The current elements a start tag closes, closed.
    fn auto_close(&self, new: &str) {
        while self.current_is(|current| current.is_some_and(|current| closes_current(new, current))) {
            self.pop();
        }
    }

    /// The `html`, `head` or `body` element a start tag needs, opened.
    fn check_implied(&self, new: &str) {
        if new == "html" {
            return;
        }
        if self.state.borrow().open.is_empty() {
            self.push("html", Vec::new());
        }
        if matches!(new, "body" | "head") {
            return;
        }
        let (depth, seen, in_head_or_body) = {
            let state = self.state.borrow();
            (state.open.len(), state.seen, state.tags.iter().any(|tag| tag == "body" || tag == "head"))
        };
        if depth <= 1 && IMPLY_HEAD.contains(&new) {
            if seen < Seen::Head {
                self.push("head", Vec::new());
            }
        } else if !matches!(new, "noframes" | "frame" | "frameset") && seen < Seen::Body && !in_head_or_body {
            self.push("body", Vec::new());
        }
    }

    /// The characters since the last tag placed: text in the head (or the `html` element) ends
    /// it, text outside any element opens one, spaces there are left out.
    fn flush_text(&self) {
        let text = std::mem::take(&mut self.state.borrow_mut().text);
        if text.is_empty() {
            return;
        }
        let blank = text.bytes().all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'));
        let (outside, in_html_or_head) = (
            self.current_is(|current| current.is_none()),
            self.current_is(|current| matches!(current, Some("html" | "head"))),
        );
        if outside {
            if blank {
                return;
            }
            self.check_implied("p");
        } else if in_html_or_head && !blank {
            self.auto_close("p");
            self.check_implied("p");
        }
        let Some(&element) = self.state.borrow().open.last() else { return };
        let mut dom = self.dom.borrow_mut();
        match dom.last_child(element) {
            Some(last) => dom.append_tail(last, text),
            None => dom.append_text(element, text),
        }
    }

    fn start_tag(&self, tag: html5ever::tokenizer::Tag) -> TokenSinkResult<()> {
        self.flush_text();
        let name = short_name(&tag.name);
        self.auto_close(&name);
        self.check_implied(&name);
        let dropped = {
            let state = self.state.borrow();
            (name == "html" && !state.open.is_empty())
                || (name == "head" && state.open.len() != 1)
                || (name == "body" && state.tags.iter().any(|open| open == "body"))
        };
        if dropped {
            self.state.borrow_mut().depth += 1;
            return TokenSinkResult::Continue;
        }
        if self.state.borrow().open.len() >= MAX_DEPTH {
            self.state.borrow_mut().halted = true;
            return TokenSinkResult::Continue;
        }
        // the first of a repeated name kept (names repeat once cut short)
        let mut attrs: Vec<(String, String)> = Vec::with_capacity(tag.attrs.len());
        for attr in &tag.attrs {
            let key = name_of(&attr.name);
            if !attrs.iter().any(|(existing, _)| *existing == key) {
                attrs.push((key, attr.value.to_string()));
            }
        }
        self.push(&name, attrs);
        if tag.self_closing || VOID_TAGS.contains(&name.as_str()) {
            self.pop();
            return TokenSinkResult::Continue;
        }
        match name.as_str() {
            "script" => TokenSinkResult::RawData(RawKind::ScriptData),
            "style" | "xmp" | "iframe" | "noembed" | "noframes" => TokenSinkResult::RawData(RawKind::Rawtext),
            "title" | "textarea" => TokenSinkResult::RawData(RawKind::Rcdata),
            "plaintext" => TokenSinkResult::Plaintext,
            _ => TokenSinkResult::Continue,
        }
    }

    fn end_tag(&self, name: &str) {
        self.flush_text();
        let mut state = self.state.borrow_mut();
        if state.depth > 0 && matches!(name, "html" | "body" | "head") {
            state.depth -= 1;
            return;
        }
        let Some(position) = state.tags.iter().rposition(|open| open == name) else { return };
        let priority = end_priority(name);
        if state.tags[position + 1..].iter().any(|inner| end_priority(inner) > priority) {
            return;
        }
        state.open.truncate(position);
        state.tags.truncate(position);
    }
}

impl TokenSink for Builder<'_> {
    type Handle = ();

    fn process_token(&self, token: Token, _line_number: u64) -> TokenSinkResult<()> {
        if self.state.borrow().halted {
            return TokenSinkResult::Continue;
        }
        match token {
            Token::TagToken(tag) => match tag.kind {
                TagKind::StartTag => return self.start_tag(tag),
                TagKind::EndTag => self.end_tag(&short_name(&tag.name)),
            },
            Token::CharacterTokens(text) => self.state.borrow_mut().text.push_str(&text),
            Token::CommentToken(_) | Token::EOFToken => self.flush_text(),
            Token::NullCharacterToken | Token::DoctypeToken(_) | Token::ParseError(_) => {}
        }
        TokenSinkResult::Continue
    }
}

/// The longest tag or attribute name libxml2 keeps (in bytes); the rest of a longer one is left out.
const MAX_NAME_LEN: usize = 100;

/// A tag or attribute name as the tree keeps it: its ASCII letters lower-cased (by the tokenizer),
/// cut to [`MAX_NAME_LEN`].
fn short_name(name: &str) -> String {
    let mut end = name.len().min(MAX_NAME_LEN);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_owned()
}

/// An attribute's name as the tree keeps it.
fn name_of(qual: &html5ever::QualName) -> String {
    match &qual.prefix {
        Some(prefix) if !prefix.is_empty() => short_name(&format!("{}:{}", prefix, qual.local)),
        _ => short_name(&qual.local),
    }
}

/// The page's first root element (its `<html>`), built as libxml2's HTML parser builds it.
fn build(dom: &mut Dom, html: &str) -> Option<Node> {
    let builder = Builder {
        dom: RefCell::new(dom),
        state: RefCell::new(BuildState {
            open: Vec::new(),
            tags: Vec::new(),
            root: None,
            seen: Seen::Nothing,
            depth: 0,
            text: String::new(),
            halted: false,
        }),
    };
    let tokenizer = Tokenizer::new(builder, TokenizerOpts::default());
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(html));
    while !matches!(tokenizer.feed(&input), TokenizerResult::Done) {}
    tokenizer.end();
    tokenizer.sink.state.borrow().root
}

#[cfg(test)]
mod tests;
