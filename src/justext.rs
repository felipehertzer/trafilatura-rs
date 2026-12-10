//! The paragraph classifier derived from jusText (as the fork keeps it): text blocks split at
//! block tags, classified by length and link density, then by their neighbours; no stopwords.

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::parse::is_invalid_xml_char;
use crate::pattern::Pattern;
use crate::settings::BASIC_CLEAN_XPATH;
use crate::tree::{Dom, Node};
use crate::utils::char_len;

const PARAGRAPH_TAGS: &[&str] = &[
    "body",
    "blockquote",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "div",
    "dl",
    "dt",
    "fieldset",
    "form",
    "legend",
    "optgroup",
    "option",
    "p",
    "pre",
    "select",
    "table",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ol",
    "ul",
    "li",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "address",
    "article",
    "aside",
    "details",
    "dialog",
    "dir",
    "figcaption",
    "figure",
    "footer",
    "header",
    "hgroup",
    "hr",
    "main",
    "menu",
    "nav",
    "section",
    "summary",
];
/// The page title, hidden data, scrolling link farms, raw-text fallbacks, overlays.
const SKIP: &[&str] = &["head", "marquee", "textarea", "iframe", "noembed", "noframes", "dialog"];
static HIDDEN: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"display\s*:\s*none"));
static KEEP_HIDDEN: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i("faq|accordion|collaps"));

pub const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
/// Inline markup carried into the output.
const INLINE: &[&str] = &[
    "a", "b", "strong", "i", "em", "u", "kbd", "samp", "tt", "var", "sub", "sup", "code", "del", "s", "strike", "img",
];

const LENGTH_LOW: usize = 50;
const LENGTH_HIGH: usize = 150;
const MAX_LINK_DENSITY: f64 = 0.25;

static NEWLINES: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\s*[\n\r]\s*"));
static SPACES: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[^\S\n]+"));

fn normalize(text: &str) -> String {
    SPACES.replace_all(&NEWLINES.replace_all(text, "\n"), " ").into_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Bad,
    Short,
    NearGood,
    Good,
}

fn classify(text: &str, link_chars: usize, in_select: bool) -> Class {
    let length = char_len(text);
    if link_chars as f64 / length as f64 > MAX_LINK_DENSITY || in_select || text.contains('\u{a9}') {
        return Class::Bad;
    }
    if length < LENGTH_LOW {
        return if link_chars > 0 { Class::Bad } else { Class::Short };
    }
    if length > LENGTH_HIGH { Class::Good } else { Class::NearGood }
}

/// The nearest class not in `skip`, on each side ("bad" past the ends).
fn nearest(classes: &[Class], skip: &[Class]) -> (Vec<Class>, Vec<Class>) {
    let mut left = Vec::with_capacity(classes.len());
    let mut last = Class::Bad;
    for class in classes {
        left.push(last);
        if !skip.contains(class) {
            last = *class;
        }
    }
    let mut right = Vec::with_capacity(classes.len());
    last = Class::Bad;
    for class in classes.iter().rev() {
        right.push(last);
        if !skip.contains(class) {
            last = *class;
        }
    }
    right.reverse();
    (left, right)
}

/// Short and near-good paragraphs follow their neighbours.
fn revise(classes: &mut [Class]) {
    let (prev_gb, next_gb) = nearest(classes, &[Class::Short, Class::NearGood]);
    let (prev_any, next_any) = nearest(classes, &[Class::Short]);
    for index in 0..classes.len() {
        if classes[index] != Class::Short {
            continue;
        }
        let (prev, next) = (prev_gb[index], next_gb[index]);
        classes[index] = if prev == next {
            prev
        } else {
            let near = if prev == Class::Bad { prev_any[index] } else { next_any[index] };
            if near == Class::NearGood { Class::Good } else { Class::Bad }
        };
    }
    let (prev_gb, next_gb) = nearest(classes, &[Class::NearGood]);
    for index in 0..classes.len() {
        if classes[index] == Class::NearGood {
            classes[index] =
                if prev_gb[index] == Class::Bad && next_gb[index] == Class::Bad { Class::Bad } else { Class::Good };
        }
    }
}

/// Subtrees left out of the text (their tail is kept).
fn skipped(dom: &Dom, tag: &str, elem: Node) -> bool {
    if SKIP.contains(&tag) {
        return true;
    }
    if tag == "noscript" {
        return dom.is_empty(elem) && dom.text_or_empty(elem).trim_start().starts_with('<');
    }
    if matches!(tag, "html" | "body") {
        return false;
    }
    if matches!(dom.get_or_empty(elem, "role").to_lowercase().as_str(), "dialog" | "alertdialog") {
        return true;
    }
    match dom.get(elem, "style").filter(|style| !style.is_empty()) {
        Some(style) => {
            HIDDEN.is_match(style)
                && !KEEP_HIDDEN.is_match(&format!(
                    "{} {}",
                    dom.get_or_empty(elem, "class"),
                    dom.get_or_empty(elem, "id")
                ))
        }
        None => false,
    }
}

/// A block's output tag: its heading level, code, a list item's list, a quote, or a paragraph.
fn kind(stack: &[String]) -> String {
    if let Some(last) = stack.last()
        && HEADINGS.contains(&last.as_str())
    {
        return last.clone();
    }
    let has = |tag: &str| stack.iter().any(|open| open == tag);
    if has("pre") {
        return "code".to_owned();
    }
    if has("li") || has("dd") || has("dt") {
        return stack
            .iter()
            .find(|open| matches!(open.as_str(), "ol" | "ul"))
            .cloned()
            .unwrap_or_else(|| "ul".to_owned());
    }
    if has("blockquote") {
        return "quote".to_owned();
    }
    "p".to_owned()
}

#[derive(Clone, Debug)]
enum Piece {
    Text(String),
    Open(Node),
    Close,
}

struct Walk<'a> {
    dom: &'a Dom,
    root: Node,
    dropped: HashSet<Node>,
    blocks: Vec<(String, String, usize, Vec<Piece>)>,
    classes: Vec<Class>,
    pieces: Vec<Piece>,
    inline: Vec<Node>,
    opened: Vec<Node>,
    stack: Vec<String>,
    lists: Vec<usize>,
    link_chars: usize,
    links: bool,
    list_count: usize,
}

impl Walk<'_> {
    fn close(&mut self) {
        if !self.pieces.is_empty() {
            let text: String = self
                .pieces
                .iter()
                .filter_map(|piece| if let Piece::Text(text) = piece { Some(text.as_str()) } else { None })
                .collect();
            let kind = kind(&self.stack);
            let text = if kind == "code" {
                text.trim_start_matches(['\r', '\n']).trim_end().to_owned()
            } else {
                normalize(text.trim())
            };
            if !text.is_empty() {
                let mut pieces: Vec<Piece> = self.opened.iter().map(|node| Piece::Open(*node)).collect();
                pieces.append(&mut self.pieces.clone());
                let class = classify(&text, self.link_chars, self.stack.iter().any(|open| open == "select"));
                self.blocks.push((text, kind, self.lists.first().copied().unwrap_or(0), pieces));
                self.classes.push(class);
            }
            self.pieces.clear();
            self.link_chars = 0;
        }
        self.opened = self.inline.clone();
    }

    fn text(&mut self, text: Option<&str>) {
        let Some(text) = text.filter(|text| !text.is_empty()) else { return };
        if text.chars().all(char::is_whitespace) && !self.stack.iter().any(|open| open == "pre") {
            self.pieces.push(Piece::Text(" ".to_owned()));
        } else {
            self.pieces.push(Piece::Text(text.to_owned()));
            if self.links {
                self.link_chars += char_len(&normalize(text));
            }
        }
    }

    fn walk(&mut self, root: Node) {
        let dom = self.dom;
        // An element to start, or one to end (with its tag without a namespace).
        let mut steps = vec![(root, None::<String>)];
        while let Some((elem, ending)) = steps.pop() {
            if let Some(tag) = ending {
                if PARAGRAPH_TAGS.contains(&tag.as_str()) {
                    self.close();
                    self.stack.pop();
                    if matches!(tag.as_str(), "ol" | "ul" | "dl") {
                        self.lists.pop();
                    }
                } else if INLINE.contains(&tag.as_str()) {
                    self.pieces.push(Piece::Close);
                    self.inline.pop();
                    if tag == "a" {
                        self.links = false;
                    }
                }
                self.text(dom.tail(elem));
                continue;
            }
            let tag = local_name(dom.tag(elem)).to_owned();
            if elem != self.root && (self.dropped.contains(&elem) || skipped(dom, &tag, elem)) {
                self.pieces.push(Piece::Text(" ".to_owned()));
                self.text(dom.tail(elem));
                continue;
            }
            if PARAGRAPH_TAGS.contains(&tag.as_str()) {
                self.close();
                self.stack.push(tag.clone());
                if matches!(tag.as_str(), "ol" | "ul" | "dl") {
                    self.list_count += 1;
                    self.lists.push(self.list_count);
                }
            } else if tag == "br" {
                let space = if self.stack.iter().any(|open| open == "pre") { "\n" } else { " " };
                self.pieces.push(Piece::Text(space.to_owned()));
            } else if INLINE.contains(&tag.as_str()) {
                self.pieces.push(Piece::Open(elem));
                self.inline.push(elem);
                if tag == "a" {
                    self.links = true;
                }
            }
            self.text(dom.text(elem));
            steps.push((elem, Some(tag)));
            for child in dom.children(elem).iter().rev() {
                steps.push((*child, None));
            }
        }
    }
}

/// A tag without its namespace (`{http://www.w3.org/1999/xhtml}p` is `p`).
fn local_name(tag: &str) -> &str {
    tag.rsplit_once('}').map_or(tag, |(_, local)| local)
}

/// Text without the characters an XML tree cannot hold.
fn xml_text(text: &str) -> String {
    text.chars().filter(|ch| !is_invalid_xml_char(*ch)).collect()
}

/// A block element holding the inline markup; elements open at the start of the block are
/// opened again.
fn build(dom: &mut Dom, text: &str, kind: &str, pieces: &[Piece]) -> Node {
    let block = dom.element("p");
    if kind == "code" {
        dom.set_text(block, Some(text.to_owned()));
        return block;
    }
    let mut stack = vec![block];
    for piece in pieces {
        match piece {
            Piece::Close => {
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            Piece::Text(text) => {
                let text = xml_text(text);
                let current = *stack.last().expect("the block");
                match dom.last_child(current) {
                    Some(last) => {
                        let joined = format!("{}{text}", dom.tail_or_empty(last));
                        dom.set_tail(last, Some(joined));
                    }
                    None => {
                        let joined = format!("{}{text}", dom.text_or_empty(current));
                        dom.set_text(current, Some(joined));
                    }
                }
            }
            Piece::Open(node) => {
                let tag = local_name(dom.tag(*node)).to_owned();
                let keep: &[&str] = match tag.as_str() {
                    "a" => &["href"],
                    "img" => &["src", "alt", "title", "width", "height"],
                    _ => &[],
                };
                let attrs: Vec<(String, String)> = dom
                    .attrs(*node)
                    .iter()
                    .filter(|(key, value)| {
                        !value.is_empty()
                            && (keep.contains(&key.as_str()) || (tag == "img" && key.starts_with("data-src")))
                    })
                    .map(|(key, value)| (key.clone(), xml_text(value)))
                    .collect();
                let parent = *stack.last().expect("the block");
                let child = dom.sub_element(parent, &tag);
                dom.set_attrs(child, attrs);
                stack.push(child);
            }
        }
    }
    block
}

/// Collapse the whitespace across the element boundaries of a block, as in its plain text.
pub fn tidy_spacing(dom: &mut Dom, block: Node) {
    // The text and tail slots of the block in document order: (element, is_tail).
    fn slots(dom: &Dom, elem: Node, out: &mut Vec<(Node, bool)>) {
        out.push((elem, false));
        for child in dom.children(elem) {
            slots(dom, *child, out);
        }
        out.push((elem, true));
    }
    let get =
        |dom: &Dom, (elem, tail): (Node, bool)| if tail { dom.tail(elem) } else { dom.text(elem) }.map(str::to_owned);
    let set = |dom: &mut Dom, (elem, tail): (Node, bool), value: String| {
        if tail { dom.set_tail(elem, Some(value)) } else { dom.set_text(elem, Some(value)) }
    };
    let mut order = Vec::new();
    slots(dom, block, &mut order);
    let mut space = true;
    let mut last: Option<(Node, bool)> = None;
    for slot in order {
        let Some(value) = get(dom, slot).filter(|value| !value.is_empty()) else { continue };
        let mut value = normalize(&value);
        if space {
            let previous = last.and_then(|last| get(dom, last).map(|text| (last, text)));
            match previous {
                Some((previous_slot, text)) if value.starts_with('\n') && text.ends_with(' ') => {
                    set(dom, previous_slot, text.trim_end_matches(' ').to_owned());
                }
                _ => value = value.trim_start().to_owned(),
            }
        }
        set(dom, slot, value.clone());
        if let Some(end) = value.chars().last() {
            space = end.is_whitespace();
            last = Some(slot);
        }
    }
    if let Some(last) = last
        && let Some(text) = get(dom, last)
    {
        set(dom, last, text.trim_end().to_owned());
    }
}

/// The content blocks of a tree: (text, kind, list number, block element).
pub fn extract_paragraphs(dom: &mut Dom, root: Node) -> Vec<(String, String, usize, Node)> {
    let dropped: HashSet<Node> = BASIC_CLEAN_XPATH.select(dom, root).into_iter().collect();
    let mut walk = Walk {
        dom,
        root,
        dropped,
        blocks: Vec::new(),
        classes: Vec::new(),
        pieces: Vec::new(),
        inline: Vec::new(),
        opened: Vec::new(),
        stack: Vec::new(),
        lists: Vec::new(),
        link_chars: 0,
        links: false,
        list_count: 0,
    };
    walk.walk(root);
    walk.close();
    let mut classes = walk.classes;
    let blocks = walk.blocks;
    revise(&mut classes);
    blocks
        .into_iter()
        .zip(classes)
        .filter(|(_, class)| *class == Class::Good)
        .map(|((text, kind, list, pieces), _)| {
            let block = build(dom, &text, &kind, &pieces);
            (text, kind, list, block)
        })
        .collect()
}

#[cfg(test)]
mod tests;
