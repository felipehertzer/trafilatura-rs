//! The extracted tree's helpers (deleting, emptiness) and its plain-text output.
//!
//! Only plain text for now: the Markdown rendering of formatting, links and quotes comes with the
//! callers that ask for it.

use std::sync::LazyLock;

use crate::pattern::Pattern;
use crate::settings::{INLINE_CARRIED, INLINE_CONSUMING, INLINE_FORMATTABLE};
use crate::tree::{Dom, Node};
use crate::utils::{sanitize, text_chars_test};

const NEWLINE_ELEMS: &[&str] = &["graphic", "head", "lb", "list", "p", "quote", "row", "table"];
const SPECIAL_FORMATTING: &[&str] = &["code", "del", "head", "hi", "ref", "item", "cell"];

/// Remove the element and its subtree; its tail joins the previous element's tail or the
/// parent's text unless `keep_tail` is false.
pub fn delete_element(dom: &mut Dom, element: Node, keep_tail: bool) {
    let Some(parent) = dom.parent(element) else { return };
    if keep_tail && let Some(tail) = dom.tail(element).filter(|tail| !tail.is_empty()).map(str::to_owned) {
        match dom.previous(element) {
            None => {
                let joined = format!("{}{tail}", dom.text_or_empty(parent));
                dom.set_text(parent, Some(joined));
            }
            Some(previous) => {
                let joined = format!("{}{tail}", dom.tail_or_empty(previous));
                dom.set_tail(previous, Some(joined));
            }
        }
    }
    dom.remove(element);
}

/// Whether the element is a line break before inline content.
pub fn separates_inline(dom: &Dom, element: Node) -> bool {
    dom.is(element, "lb") && dom.next(element).is_some_and(|next| INLINE_CARRIED.contains(&dom.tag(next)))
}

/// Whether an empty element must stay: a root, an image, code's content, a line break before
/// inline content, a padding cell.
pub fn keeps_empty(dom: &Dom, element: Node) -> bool {
    match dom.parent(element) {
        None => true,
        Some(parent) => {
            dom.is(element, "graphic")
                || dom.is(parent, "code")
                || separates_inline(dom, element)
                || is_padding_cell(dom, element)
        }
    }
}

/// An empty cell that keeps the following values of its row in their columns.
pub fn is_padding_cell(dom: &Dom, element: Node) -> bool {
    dom.is(element, "cell")
        && dom.parent(element).is_some_and(|parent| text_chars_test(Some(&dom.itertext(parent).concat())))
}

/// Remove the elements left without any text, bottom-up.
pub fn remove_empty_elements(dom: &mut Dom, tree: Node) -> Node {
    for element in dom.iter(tree).into_iter().rev() {
        if dom.is_empty(element)
            && !text_chars_test(dom.text(element))
            && !text_chars_test(dom.tail(element))
            && !keeps_empty(dom, element)
        {
            delete_element(dom, element, false);
        }
    }
    tree
}

/// A complete entity reference: numeric, or a name ending in a semicolon.
static ENTITY: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"&(#(?:[0-9]+|[xX][0-9a-fA-F]+);|[A-Za-z][A-Za-z0-9]+;)"));

/// A numeric reference's character, as HTML decodes it.
fn numeric_reference(digits: &str) -> String {
    let code = match digits.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => digits.parse::<u32>().ok(),
    };
    let replaced = match code {
        Some(code @ 0x80..=0x9f) => {
            let replacement = html5ever::data::C1_REPLACEMENTS[(code - 0x80) as usize];
            Some(replacement.unwrap_or_else(|| char::from_u32(code).unwrap_or('\u{fffd}')))
        }
        Some(0) | None => None,
        Some(code) => char::from_u32(code),
    };
    replaced.unwrap_or('\u{fffd}').to_string()
}

/// The characters a named reference stands for (`amp;`, or `amp` for the names HTML knows without
/// a semicolon). The table also holds the prefixes of names, for the tokenizer: they are none.
fn named_entity(name: &str) -> Option<String> {
    let (first, second) = html5ever::data::NAMED_ENTITIES.get(name).filter(|(first, _)| *first != 0)?;
    let mut chars = String::new();
    chars.extend(char::from_u32(*first));
    if *second != 0 {
        chars.extend(char::from_u32(*second));
    }
    Some(chars)
}

/// `text` with its complete entity references decoded, unknown names left as written.
pub fn unescape_text(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in ENTITY.find_all(text) {
        let reference = &text[start + 1..end];
        let decoded = if let Some(digits) = reference.strip_prefix('#') {
            Some(numeric_reference(digits.trim_end_matches(';')))
        } else {
            named_entity(reference)
        };
        if let Some(decoded) = decoded {
            out.push_str(&text[last..start]);
            out.push_str(&decoded);
            last = end;
        }
    }
    out.push_str(&text[last..]);
    out
}

/// A character reference as HTML reads it in text: numeric, or a name (the longest known one
/// when no semicolon closes it).
static REFERENCE: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"&(#[0-9]+;?|#[xX][0-9a-fA-F]+;?|[^\t\n\f <&#;]{1,32};?)"));

/// `text` with its character references decoded as HTML decodes them in text.
pub fn unescape_html(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in REFERENCE.find_all(text) {
        let reference = &text[start + 1..end];
        out.push_str(&text[last..start]);
        last = end;
        if let Some(digits) = reference.strip_prefix('#') {
            out.push_str(&numeric_reference(digits.trim_end_matches(';')));
            continue;
        }
        let entity = named_entity;
        if let Some(decoded) = entity(reference) {
            out.push_str(&decoded);
            continue;
        }
        // The longest known name the reference starts with, the rest kept as written.
        let prefix = (2..reference.len())
            .rev()
            .filter(|cut| reference.is_char_boundary(*cut))
            .find_map(|cut| entity(&reference[..cut]).map(|decoded| (decoded, &reference[cut..])));
        match prefix {
            Some((decoded, rest)) => {
                out.push_str(&decoded);
                out.push_str(rest);
            }
            None => out.push_str(&text[start..end]),
        }
    }
    out.push_str(&text[last..]);
    out
}

fn last_char(out: &[String]) -> Option<char> {
    out.last().and_then(|text| text.chars().last())
}

/// Whether what was emitted last already separates content: nothing, a space, a newline, a pipe.
fn after_separator(out: &[String]) -> bool {
    matches!(last_char(out), None | Some(' ' | '\n' | '|'))
}

fn consumes_inline_children(dom: &Dom, element: Node) -> bool {
    INLINE_CONSUMING.contains(&dom.tag(element)) && !dom.is_empty(element)
}

/// The plain-text marker of a list item: "- ", indented by its nesting; a description's
/// definition gets no bullet.
fn list_marker(dom: &Dom, item: Node) -> String {
    let outer = dom.ancestors(item).into_iter().find(|ancestor| dom.is(*ancestor, "item"));
    let indent = match outer {
        Some(outer) => " ".repeat(list_marker(dom, outer).chars().count()),
        None => {
            let lists = dom.ancestors(item).into_iter().filter(|ancestor| dom.is(*ancestor, "list")).count();
            "  ".repeat(lists.saturating_sub(1))
        }
    };
    let parent = dom.parent(item);
    if parent.is_some_and(|parent| dom.get(parent, "rend") == Some("dl"))
        && dom.get_or_empty(item, "rend").starts_with("dd-")
    {
        return format!("{indent}  ");
    }
    format!("{indent}- ")
}

/// A code span (kept as it is), or a bracket not already escaped.
static UNESCAPED_BRACKET: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    fancy_regex::Regex::new(r"(?s)((?<![\\`])(`+)(?!`).+?(?<!`)\2(?!`))|(?<!\\)([\[\]])").expect("a valid pattern")
});

/// A Markdown link (or bracketed text without a target), its brackets escaped outside code spans.
fn md_link(text: &str, url: Option<&str>) -> String {
    let escaped = UNESCAPED_BRACKET.replace_all(text, |found: &fancy_regex::Captures<'_, str>| match found.get(1) {
        Some(code) => code.as_str().to_owned(),
        None => format!("\\{}", &found[3]),
    });
    match url {
        None => format!("[{escaped}]"),
        Some(url) if url.contains([' ', '<', '>', '(', ')']) => {
            let inner = url.replace('\\', "\\\\").replace('<', "\\<").replace('>', "\\>");
            format!("[{escaped}](<{inner}>)")
        }
        Some(url) => format!("[{escaped}]({url})"),
    }
}

fn image_markup(dom: &Dom, element: Node) -> String {
    let alt = format!("{} {}", dom.get_or_empty(element, "title"), dom.get_or_empty(element, "alt")).trim().to_owned();
    format!("!{}", md_link(&alt, Some(dom.get_or_empty(element, "src"))))
}

fn collect_inline_text(dom: &Dom, element: Node) -> String {
    let mut parts = String::new();
    if let Some(text) = dom.text(element) {
        parts.push_str(text);
    }
    for child in dom.children(element) {
        let tag = dom.tag(*child);
        if tag == "graphic" {
            parts.push_str(&image_markup(dom, *child));
        } else if tag == "lb" {
            parts.push('\n');
        } else if INLINE_FORMATTABLE.contains(&tag) {
            parts.push_str(&replace_element_text(dom, *child, false));
        } else if let Some(text) = dom.text(*child) {
            parts.push_str(text);
        }
        if let Some(tail) = dom.tail(*child) {
            parts.push_str(tail);
        }
    }
    parts
}

fn closes_container(dom: &Dom, element: Node, tag: &str) -> bool {
    if dom.is(element, tag) {
        return dom.is_empty(element);
    }
    match dom.next(element) {
        None => true,
        Some(next) => tag == "item" && dom.is(next, "item"),
    }
}

fn opens_item(dom: &Dom, element: Node) -> bool {
    let mut current = element;
    while !dom.is(current, "item") {
        let Some(parent) = dom.parent(current) else { return false };
        if dom.previous(current).is_some() || text_chars_test(dom.text(parent)) {
            return false;
        }
        current = parent;
    }
    true
}

fn item_needs_marker(dom: &Dom, item: Node) -> bool {
    if text_chars_test(dom.text(item)) {
        return true;
    }
    for child in dom.children(item) {
        if dom.is(*child, "list") {
            return false;
        }
        let text = format!("{}{}", dom.itertext(*child).concat(), dom.tail_or_empty(*child));
        if text_chars_test(Some(&text)) || !dom.iter_tags(*child, &["graphic"]).is_empty() {
            return true;
        }
    }
    false
}

fn escape_cell(text: &str, in_cell: bool) -> String {
    if in_cell { text.replace('|', "\\|").replace('\n', " ") } else { text.to_owned() }
}

/// The element's own text (its inline children's too when it folds them in), links and cells
/// as the text output writes them; not its tail.
pub fn replace_element_text(dom: &Dom, element: Node, _in_cell: bool) -> String {
    let mut text = if consumes_inline_children(dom, element) {
        collect_inline_text(dom, element)
    } else {
        dom.text_or_empty(element).to_owned()
    };
    if dom.is(element, "ref") {
        let stripped = text.trim().to_owned();
        if !stripped.is_empty() {
            let target = dom.get(element, "target").filter(|target| !target.is_empty());
            let link = md_link(&stripped, target);
            text = text.replacen(&stripped, &link, 1);
        }
    }
    if dom.is(element, "cell") {
        text = text.trim().to_owned();
        if !text.is_empty() && !dom.is_empty(element) {
            text.push(' ');
        }
    }
    text
}

fn append_spaced(out: &mut Vec<String>, text: &str) {
    let text = if text.starts_with(' ') && after_separator(out) { &text[1..] } else { text };
    if !text.is_empty() {
        out.push(text.to_owned());
    }
}

fn append_tail(dom: &Dom, element: Node, out: &mut Vec<String>, in_cell: bool, in_item: bool) {
    let Some(tail) = dom.tail(element).filter(|tail| !tail.is_empty()) else { return };
    let tag = dom.tag(element);
    if in_cell || in_item || tag == "list" {
        let mut core = tail.trim().to_owned();
        if !core.is_empty()
            && (tail.chars().next().is_some_and(char::is_whitespace) || !INLINE_FORMATTABLE.contains(&tag))
        {
            core = format!(" {core}");
        }
        if tail.chars().last().is_some_and(char::is_whitespace)
            && dom.next(element).is_some_and(|next| INLINE_CARRIED.contains(&dom.tag(next)))
        {
            core.push(' ');
        }
        append_spaced(out, &escape_cell(&core, in_cell));
        return;
    }
    if NEWLINE_ELEMS.contains(&tag) {
        out.push(tail.trim_start().to_owned());
    } else {
        out.push(tail.to_owned());
    }
}

fn process_element(dom: &Dom, element: Node, out: &mut Vec<String>, in_cell: bool, in_item: bool) {
    let tag = dom.tag(element);
    let in_cell = in_cell || tag == "cell";
    let in_item = in_item || tag == "item";
    if tag == "cell" && dom.previous(element).is_none() {
        out.push("| ".to_owned());
    }
    if NEWLINE_ELEMS.contains(&tag) && !in_cell && !in_item && !after_separator(out) {
        out.push("\n".to_owned());
    } else if matches!(tag, "head" | "p" | "quote" | "table")
        && !last_char(out).is_some_and(char::is_whitespace)
        && !after_separator(out)
        && (dom.text(element).is_some_and(|text| !text.is_empty())
            || dom.is_empty(element)
            || !dom.is(dom.children(element)[0], "lb"))
    {
        out.push(" ".to_owned());
    }

    let consumes = consumes_inline_children(dom, element);
    let renders_inline = dom.text(element).is_some_and(|text| !text.is_empty()) || consumes;

    if tag == "item" && !in_cell && item_needs_marker(dom, element) {
        out.push(list_marker(dom, element));
    }
    if renders_inline && (tag != "item" || consumes || text_chars_test(dom.text(element))) {
        out.push(escape_cell(&replace_element_text(dom, element, in_cell), in_cell));
    }
    if tag == "list" && in_item && !matches!(last_char(out), None | Some('\n')) {
        out.push("\n".to_owned());
    }
    if !consumes {
        for child in dom.children(element).to_vec() {
            process_element(dom, child, out, in_cell, in_item);
        }
    }
    if !renders_inline {
        if tag == "graphic" {
            out.push(escape_cell(&image_markup(dom, element), in_cell));
            if let Some(tail) = dom.tail(element).filter(|tail| !tail.is_empty()) {
                out.push(escape_cell(&format!(" {}", tail.trim()), in_cell));
            }
        } else if NEWLINE_ELEMS.contains(&tag) {
            if tag == "row" {
                let cells: Vec<Node> =
                    dom.children(element).iter().copied().filter(|child| dom.is(*child, "cell")).collect();
                if cells.iter().any(|cell| dom.get(*cell, "role") == Some("head")) {
                    out.push(format!("\n|{}\n", "---|".repeat(cells.len())));
                }
            } else if !in_cell && (tag != "lb" || !in_item || !opens_item(dom, element)) {
                out.push("\n".to_owned());
            }
        } else if !matches!(tag, "cell" | "item") {
            if in_cell || text_chars_test(dom.tail(element)) {
                append_tail(dom, element, out, in_cell, in_item);
            }
            return;
        }
    }
    let last_in_item = in_item && closes_container(dom, element, "item");
    let last_in_cell = in_cell && closes_container(dom, element, "cell");
    if NEWLINE_ELEMS.contains(&tag) && !in_cell && !in_item {
        out.push("\n".to_owned());
    } else if tag == "cell" {
        out.push(" | ".to_owned());
    } else if (matches!(tag, "head" | "item") && in_cell && !last_in_cell)
        || (!SPECIAL_FORMATTING.contains(&tag) && !last_in_item && !last_in_cell)
    {
        append_spaced(out, " ");
    }
    if tag != "graphic" {
        append_tail(dom, element, out, in_cell, in_item);
    }
    if last_in_item && !in_cell {
        out.push("\n".to_owned());
    }
}

/// The tree as plain text: one block a line, list items marked, links in brackets.
pub fn xml_to_text(dom: &mut Dom, tree: Option<Node>) -> String {
    let Some(tree) = tree else { return String::new() };
    let copy = dom.deep_copy(tree);
    for element in dom.iter(copy) {
        if let Some(text) = dom.text(element).filter(|text| !text.is_empty()).map(unescape_text) {
            dom.set_text(element, Some(text));
        }
        if let Some(tail) = dom.tail(element).filter(|tail| !tail.is_empty()).map(unescape_text) {
            dom.set_tail(element, Some(tail));
        }
        if dom.is(element, "graphic") {
            for attribute in ["title", "alt"] {
                if let Some(value) = dom.get(element, attribute).filter(|value| !value.is_empty()).map(unescape_text) {
                    dom.set(element, attribute, &value);
                }
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    process_element(dom, copy, &mut out, false, false);
    sanitize(&out.concat(), true, false).unwrap_or_default()
}

#[cfg(test)]
mod tests;
