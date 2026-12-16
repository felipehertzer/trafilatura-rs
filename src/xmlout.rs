//! The extracted tree's output: plain text or Markdown, XML, XML-TEI, JSON and CSV, and the tree
//! helpers they share (deleting, emptiness, merging).

use std::collections::HashMap;
use std::fmt::Write;
use std::sync::LazyLock;

use crate::parse::is_invalid_xml_char;
use crate::pattern::Pattern;
use crate::settings::{Document, Format, INLINE_CARRIED, INLINE_CONSUMING, INLINE_FORMATTABLE, Options};
use crate::tree::{Dom, LiveIter, Node};
use crate::utils::{is_preformatted, py_isspace, sanitize, sanitize_tree, split_lines, text_chars_test};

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

/// A numeric reference's character, as HTML decodes it: C1 controls as their windows-1252
/// characters, NUL, surrogates and numbers past Unicode as U+FFFD, other control and
/// noncharacter code points as nothing.
fn numeric_reference(digits: &str) -> String {
    let code = match digits.strip_prefix(['x', 'X']) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => digits.parse::<u64>().ok(),
    };
    let Some(code) = code.filter(|code| *code <= 0x10FFFF).map(|code| code as u32) else {
        return "\u{fffd}".to_owned();
    };
    match code {
        0 => "\u{fffd}".to_owned(),
        0x0d => "\r".to_owned(),
        0x80..=0x9f => {
            let replacement = html5ever::data::C1_REPLACEMENTS[(code - 0x80) as usize];
            replacement.unwrap_or_else(|| char::from_u32(code).expect("a C1 control")).to_string()
        }
        0xD800..=0xDFFF => "\u{fffd}".to_owned(),
        0x1..=0x8 | 0xb | 0xe..=0x1f | 0x7f | 0xFDD0..=0xFDEF => String::new(),
        code if code & 0xFFFE == 0xFFFE => String::new(),
        code => char::from_u32(code).map(String::from).unwrap_or_default(),
    }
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
            // a reference to a character no XML tree can hold (&#12;) is left out
            Some(
                numeric_reference(digits.trim_end_matches(';'))
                    .chars()
                    .filter(|ch| !is_invalid_xml_char(*ch))
                    .collect(),
            )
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

const HI_FORMATTING: &[(&str, &str)] = &[("#b", "**"), ("#i", "*"), ("#t", "`")];
/// No Markdown for these: inline HTML, as in the HTML output.
const HI_HTML_TAGS: &[(&str, &str)] = &[("#sup", "sup"), ("#sub", "sub"), ("#u", "u")];
/// Adjacent sup and sub stay apart: they are often distinct footnote references.
const MERGEABLE_RENDS: &[&str] = &["#b", "#i", "#t", "#u"];
const WITH_ATTRIBUTES: &[&str] = &["cell", "row", "del", "graphic", "head", "hi", "item", "list", "ref"];
/// The attributes the extraction sets itself; the source's are dropped.
const XML_VALID_ATTRS: &[&str] = &["alt", "rend", "role", "src", "target", "title"];
const NESTING_WHITELIST: &[&str] = &["cell", "figure", "item", "note", "quote"];
const TEI_VALID_TAGS: &[&str] = &[
    "ab", "body", "cell", "code", "del", "div", "graphic", "head", "hi", "item", "lb", "list", "p", "quote", "ref",
    "row", "table",
];
const TEI_VALID_ATTRS: &[&str] = &["rend", "rendition", "role", "target", "type", "url"];
const TEI_REMOVE_TAIL: &[&str] = &["ab", "p"];
const TEI_DIV_SIBLINGS: &[&str] = &["p", "list", "table", "quote", "ab"];
/// Blocks, never inside a hi or ref element.
const BLOCK_ELEMS: &[&str] = &["p", "list", "table", "quote", "ab", "cell", "div", "head", "item", "row"];
/// A line that stays a paragraph break through the line cleaning, taken out at the end.
const KEEP_LINE: char = '\u{2424}';

/// The metadata fields of the outputs, in their order.
pub const META_ATTRIBUTES: &[&str] = &[
    "title",
    "author",
    "url",
    "hostname",
    "description",
    "sitename",
    "date",
    "categories",
    "tags",
    "fingerprint",
    "id",
    "license",
    "language",
    "image",
    "pagetype",
    "filedate",
];

fn hi_marker(rend: &str) -> Option<&'static str> {
    HI_FORMATTING.iter().find(|(key, _)| *key == rend).map(|(_, marker)| *marker)
}

/// Inline syntax characters, escaped wherever they are in prose.
const INLINE_SPECIAL_CHARS: &[char] = &['*', '_', '`', '~', '[', ']', '<'];
static HEADING_START: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"^( {0,3})(#{1,6})(?=[ \t]|$)"));
static QUOTE_START: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"^( {0,3})(>)"));
static BULLET_START: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"^( {0,3})([-+])(?=[ \t]|$)"));
static ORDERED_START: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"^( {0,3})(\d{1,9})([.)])(?=[ \t]|$)"));
/// An unescaped bracket; a code span first, kept as it is (escapes are literal inside it).
static UNESCAPED_BRACKET: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"(?s)((?<![\\`])(`+)(?!`).+?(?<!`)\2(?!`))|(?<!\\)([\[\]])"));
static MATH_BLOCK: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"(?s)(?<!\S)\\\[(.+?)\\\]"));
static MATH_INLINE: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\\\((.+?)\\\)"));
/// Math in Pandoc's dollar notation, so that dollar amounts and shell variables stay prose.
const DOLLAR_MATH: &str = r"(?<![\\$])\$\$[^$]+?\$\$|(?<![\\$])\$(?=[^\s$])[^$\n]*?(?<=[^\s\\])\$(?![\w({])";
static MATH_SPAN: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(&format!(r"((?s:(?<!\S)\\\[.+?\\\])|\\\(.+?\\\)|{DOLLAR_MATH})")));

/// Merge the element into its parent: its text (with its Markdown) after what precedes it.
pub fn merge_with_parent(dom: &mut Dom, element: Node, include_formatting: bool) {
    let Some(parent) = dom.parent(element) else { return };
    // inline-consuming elements fold their children into the text, the others hand them over
    let mut children = if consumes_inline_children(dom, element) { Vec::new() } else { dom.children(element).to_vec() };
    if !children.is_empty() && matches!(dom.tag(parent), "hi" | "p" | "ref") {
        // no blocks inside inline elements or paragraphs: flatten them to text first
        while let Some(block) =
            dom.children(element).iter().copied().find(|child| BLOCK_ELEMS.contains(&dom.tag(*child)))
        {
            merge_with_parent(dom, block, include_formatting);
        }
        children = dom.children(element).to_vec();
    }
    let mut full_text = replace_element_text(dom, element, include_formatting, false);
    if children.is_empty()
        && let Some(tail) = dom.tail(element)
    {
        full_text.push_str(tail);
    }
    match dom.previous(element) {
        Some(previous) => {
            let tail = match dom.tail(previous).filter(|tail| !tail.is_empty()) {
                Some(tail) => format!("{tail} {full_text}"),
                None => full_text,
            };
            dom.set_tail(previous, Some(tail));
        }
        None => {
            let text = match dom.text(parent) {
                Some(text) => format!("{text} {full_text}"),
                None => full_text,
            };
            dom.set_text(parent, Some(text));
        }
    }
    if let Some(&last) = children.last() {
        if let Some(tail) = dom.tail(element).map(str::to_owned) {
            let joined = format!("{}{tail}", dom.tail_or_empty(last));
            dom.set_tail(last, Some(joined));
        }
        for child in children {
            dom.add_previous(element, child);
        }
    }
    dom.remove(element);
}

/// No head, code or paragraph inside one of its own kind (outside the containers that may hold them).
pub fn strip_double_tags(dom: &mut Dom, tree: Node) -> Node {
    let found: Vec<Node> =
        dom.descendants(tree).into_iter().filter(|elem| matches!(dom.tag(*elem), "head" | "code" | "p")).collect();
    for elem in found.into_iter().rev() {
        let tag = dom.tag(elem).to_owned();
        let mut walk = LiveIter::descendants(dom, elem, &["code", "head", "p"]);
        while let Some(sub) = walk.next(dom) {
            if dom.is(sub, &tag) && dom.parent(sub).is_some_and(|parent| !NESTING_WHITELIST.contains(&dom.tag(parent)))
            {
                merge_with_parent(dom, sub, false);
            }
        }
    }
    tree
}

/// Escape the inline syntax characters of prose; the backslashes already before one are doubled.
fn escape_inline_specials(text: &str) -> String {
    if !text.contains(INLINE_SPECIAL_CHARS) {
        return text.to_owned();
    }
    let mut text = text.to_owned();
    for special in INLINE_SPECIAL_CHARS {
        if !text.contains(*special) {
            continue;
        }
        let mut out = String::with_capacity(text.len() + 8);
        let mut backslashes = 0;
        for ch in text.chars() {
            if ch == '\\' {
                backslashes += 1;
                continue;
            }
            if ch == *special {
                out.extend(std::iter::repeat_n('\\', 2 * backslashes + 1));
            } else {
                out.extend(std::iter::repeat_n('\\', backslashes));
            }
            backslashes = 0;
            out.push(ch);
        }
        out.extend(std::iter::repeat_n('\\', backslashes));
        text = out;
    }
    text
}

/// LaTeX math delimiters as CommonMark dollar notation.
fn convert_math(text: &str) -> String {
    let text = MATH_BLOCK.replace_with(text, |groups| {
        let (start, end) = groups[1].expect("the formula");
        format!("\n$$\n{}\n$$\n", text[start..end].trim())
    });
    MATH_INLINE.replace_with(&text, |groups| {
        let (start, end) = groups[1].expect("the formula");
        format!("${}$", &text[start..end])
    })
}

/// The prose escaped and the formulas rewritten, in one pass split at the math delimiters.
fn escape_and_convert_math(text: &str) -> String {
    if !text.contains('\\') && !text.contains('$') {
        return escape_inline_specials(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in MATH_SPAN.find_all(text) {
        out.push_str(&escape_inline_specials(&text[last..start]));
        out.push_str(&convert_math(&text[start..end]));
        last = end;
    }
    out.push_str(&escape_inline_specials(&text[last..]));
    out
}

/// The tree's prose escaped and its math rewritten; code stays verbatim (its tail is prose).
fn escape_and_convert_math_tree(dom: &mut Dom, element: Node) {
    if dom.is(element, "code") || (dom.is(element, "hi") && hi_marker(dom.get_or_empty(element, "rend")) == Some("`")) {
        return;
    }
    if let Some(text) = dom.text(element).filter(|text| !text.is_empty()).map(str::to_owned) {
        dom.set_text(element, Some(escape_and_convert_math(&text)));
    }
    for child in dom.children(element).to_vec() {
        escape_and_convert_math_tree(dom, child);
        if let Some(tail) = dom.tail(child).filter(|tail| !tail.is_empty()).map(str::to_owned) {
            dom.set_tail(child, Some(escape_and_convert_math(&tail)));
        }
    }
}

/// A leading heading, quote or list marker escaped, so that a fresh line is not read as one.
fn escape_block_start(text: &str) -> String {
    let first = text.trim_start_matches(' ').chars().next();
    if first.is_some_and(|first| !"#>-+".contains(first) && decimal_digit(first).is_none()) {
        return text.to_owned();
    }
    for pattern in [&*HEADING_START, &*QUOTE_START, &*BULLET_START, &*ORDERED_START] {
        if let Some(groups) = pattern.captures(text)
            && let Some((position, _)) = groups.iter().skip(1).rev().flatten().next()
        {
            return format!("{}\\{}", &text[..*position], &text[*position..]);
        }
    }
    text.to_owned()
}

fn decimal_digit(ch: char) -> Option<u32> {
    use crate::category::{GeneralCategory, get_general_category};
    (get_general_category(ch) == GeneralCategory::DecimalNumber).then_some(0)
}

/// The shortest run of backticks, at least `min_len` long, that the text does not hold.
fn code_fence(text: &str, min_len: usize) -> String {
    let mut fence_len = min_len;
    let mut run = 0;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            if run >= fence_len {
                fence_len = run + 1;
            }
        } else {
            run = 0;
        }
    }
    "`".repeat(fence_len)
}

/// An inline code span; an edge backtick is padded so that it does not merge with the fence.
fn code_span(text: &str) -> String {
    let fence = code_fence(text, 1);
    if text.starts_with('`') || text.ends_with('`') {
        return format!("{fence} {text} {fence}");
    }
    format!("{fence}{text}{fence}")
}

/// Wrap the text in a marker, its flanking spaces outside.
fn md_wrap(text: &str, opening: &str, closing: &str) -> String {
    let stripped = text.trim();
    if stripped.is_empty() {
        return text.to_owned();
    }
    text.replacen(stripped, &format!("{opening}{stripped}{closing}"), 1)
}

/// Wrap the text in a code span, its flanking spaces outside.
fn md_code(text: &str) -> String {
    let stripped = text.trim();
    if stripped.is_empty() {
        return text.to_owned();
    }
    text.replacen(stripped, &code_span(stripped), 1)
}

/// Splice out repeated emphasis in linear chains of `hi` (nested font tags).
fn collapse_emphasis(dom: &mut Dom, element: Node, active: &[&'static str]) {
    let mut active = active.to_vec();
    if dom.is(element, "hi") {
        if let Some(here) = hi_marker(dom.get_or_empty(element, "rend")) {
            active.push(here);
        }
        loop {
            let children = dom.children(element);
            if !dom.text(element).is_none_or(|text| text.trim().is_empty()) || children.len() != 1 {
                break;
            }
            let child = children[0];
            if !dom.is(child, "hi")
                || !dom.tail(child).is_none_or(|tail| tail.trim().is_empty())
                || !hi_marker(dom.get_or_empty(child, "rend")).is_some_and(|marker| active.contains(&marker))
            {
                break;
            }
            let text = format!("{}{}", dom.text_or_empty(element), dom.text_or_empty(child));
            dom.set_text(element, Some(text));
            for grandchild in dom.children(child).to_vec() {
                dom.append(element, grandchild);
            }
            dom.remove(child);
        }
    }
    for child in dom.children(element).to_vec() {
        collapse_emphasis(dom, child, &active);
    }
}

/// Merge adjacent `hi` siblings of the same formatting (no `**X** **Y**`).
fn merge_adjacent_hi(dom: &mut Dom, element: Node) {
    for child in dom.children(element).to_vec() {
        merge_adjacent_hi(dom, child);
    }
    let children = dom.children(element).to_vec();
    for index in (0..children.len().saturating_sub(1)).rev() {
        let (current, next) = (children[index], children[index + 1]);
        let rend = dom.get_or_empty(current, "rend");
        if dom.is(current, "hi")
            && dom.is(next, "hi")
            && rend == dom.get_or_empty(next, "rend")
            && MERGEABLE_RENDS.contains(&rend)
            && dom.is_empty(current)
            && dom.is_empty(next)
            && dom.tail(current).is_none_or(|tail| tail.trim().is_empty())
        {
            let text =
                format!("{}{}{}", dom.text_or_empty(current), dom.tail_or_empty(current), dom.text_or_empty(next));
            dom.set_text(current, Some(text));
            let tail = dom.tail(next).map(str::to_owned);
            dom.set_tail(current, tail);
            dom.remove(next);
        }
    }
}

fn last_char(out: &[String]) -> &str {
    out.last().and_then(|text| text.char_indices().last().map(|(index, _)| &text[index..])).unwrap_or("")
}

fn after_separator(out: &[String]) -> bool {
    matches!(last_char(out), "" | " " | "\n" | "|")
}

/// The Markdown marker of a list item: "N. " or "- ", indented by its nesting.
fn list_marker(dom: &Dom, item: Node, include_formatting: bool, positions: &mut HashMap<Node, usize>) -> String {
    // a nested list starts where the text of its parent item starts
    let outer = dom.ancestors(item).into_iter().find(|ancestor| dom.is(*ancestor, "item"));
    let indent = match outer {
        Some(outer) => " ".repeat(list_marker(dom, outer, include_formatting, positions).chars().count()),
        None => {
            let lists = dom.ancestors(item).into_iter().filter(|ancestor| dom.is(*ancestor, "list")).count();
            "  ".repeat(lists.saturating_sub(1))
        }
    };
    let parent = dom.parent(item);
    // numbers only in Markdown: in plain text they would be digit tokens
    if include_formatting && let Some(parent) = parent.filter(|parent| dom.get(*parent, "rend") == Some("ol")) {
        if !positions.contains_key(&item) {
            // nested lists restart at 1 to interrupt their item text (CommonMark)
            let mut position = match outer {
                None => dom.get(parent, "start").and_then(|start| start.parse().ok()).unwrap_or(1),
                Some(_) => 1,
            };
            for child in dom.children(parent) {
                positions.insert(*child, position);
                if dom.is(*child, "item") {
                    position += 1;
                }
            }
        }
        return format!("{indent}{}. ", positions[&item]);
    }
    if parent.is_some_and(|parent| dom.get(parent, "rend") == Some("dl"))
        && dom.get_or_empty(item, "rend").starts_with("dd-")
    {
        // a description's definition continues under its term, without a bullet
        return format!("{indent}  ");
    }
    format!("{indent}- ")
}

/// A Markdown link or image, its text's brackets escaped, its target safe for CommonMark.
fn md_link(text: &str, url: Option<&str>, image: bool) -> String {
    let escaped = UNESCAPED_BRACKET.replace_with(text, |groups| match (groups[1], groups[3]) {
        (Some((start, end)), _) => text[start..end].to_owned(),
        (None, Some((start, end))) => format!("\\{}", &text[start..end]),
        _ => String::new(),
    });
    let prefix = if image { "!" } else { "" };
    let Some(url) = url else { return format!("{prefix}[{escaped}]") };
    format!("{prefix}[{escaped}]({})", md_dest(url))
}

/// A Markdown link destination, in angle brackets when it holds spaces or parentheses: a
/// backslash and the brackets escaped, so that one in the URL does not end it early.
fn md_dest(url: &str) -> String {
    if url.contains([' ', '<', '>', '(', ')']) {
        format!("<{}>", url.replace('\\', "\\\\").replace('<', "\\<").replace('>', "\\>"))
    } else {
        url.to_owned()
    }
}

/// The numbered reference link definitions: `[1]: https://example.org/`, one a line.
pub fn format_references(references: &[String]) -> String {
    references
        .iter()
        .enumerate()
        .map(|(index, url)| format!("[{}]: {}", index + 1, md_dest(url)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn consumes_inline_children(dom: &Dom, element: Node) -> bool {
    INLINE_CONSUMING.contains(&dom.tag(element)) && !dom.is_empty(element)
}

/// The #-marker of a heading, level 2 by default.
fn heading_prefix(dom: &Dom, element: Node) -> String {
    let level = dom.get_or_empty(element, "rend");
    let number =
        level.chars().nth(1).and_then(|ch| ch.to_digit(10)).filter(|number| (1..=6).contains(number)).unwrap_or(2);
    "#".repeat(number as usize)
}

/// A graphic as a Markdown image: `![title alt](src)`.
fn image_markup(dom: &Dom, element: Node, include_formatting: bool) -> String {
    let alt = format!("{} {}", dom.get_or_empty(element, "title"), dom.get_or_empty(element, "alt")).trim().to_owned();
    let alt = if include_formatting { escape_inline_specials(&alt) } else { alt };
    md_link(&alt, Some(dom.get_or_empty(element, "src")), true)
}

/// The text of an element and of its inline children.
fn collect_inline_text(
    dom: &mut Dom,
    element: Node,
    include_formatting: bool,
    references: &mut Option<Vec<String>>,
) -> String {
    let mut parts: Vec<String> =
        dom.text(element).filter(|text| !text.is_empty()).map(str::to_owned).into_iter().collect();
    for child in dom.children(element).to_vec() {
        let tag = dom.tag(child).to_owned();
        if tag == "graphic" {
            parts.push(image_markup(dom, child, include_formatting));
        } else if tag == "lb" {
            parts.push("\n".to_owned());
        } else if INLINE_FORMATTABLE.contains(&tag.as_str()) {
            parts.push(element_text(dom, child, include_formatting, false, references));
        } else if let Some(text) = dom.text(child).filter(|text| !text.is_empty()) {
            // a structural tag in an inline one (malformed input)
            parts.push(text.to_owned());
        }
        if let Some(tail) = dom.tail(child).filter(|tail| !tail.is_empty()) {
            parts.push(tail.to_owned());
        }
    }
    parts.concat()
}

/// Whether the element carries the end of its item or cell.
fn closes_container(dom: &Dom, element: Node, tag: &str) -> bool {
    if dom.is(element, tag) {
        return dom.is_empty(element);
    }
    // a following item closes the current one, any other sibling continues it
    dom.next(element).is_none_or(|next| tag == "item" && dom.is(next, "item"))
}

/// Whether nothing of the enclosing item comes before the element.
fn opens_item(dom: &Dom, element: Node) -> bool {
    let mut element = element;
    while !dom.is(element, "item") {
        let Some(parent) = dom.parent(element) else { return false };
        if dom.previous(element).is_some() || text_chars_test(dom.text(parent)) {
            return false;
        }
        element = parent;
    }
    true
}

/// Whether the item shows content of its own before any sublist.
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

/// Pipes and line breaks escaped in a table cell.
fn escape_cell(text: &str, in_cell: bool) -> String {
    if in_cell { text.replace('|', "\\|").replace('\n', " ") } else { text.to_owned() }
}

/// The element's own text (its inline children for an inline one), with its Markdown; the tail
/// is the caller's.
pub fn replace_element_text(dom: &mut Dom, element: Node, include_formatting: bool, in_cell: bool) -> String {
    element_text(dom, element, include_formatting, in_cell, &mut None)
}

/// `replace_element_text`, links written as numbered references with a table of their targets.
fn element_text(
    dom: &mut Dom,
    element: Node,
    include_formatting: bool,
    in_cell: bool,
    references: &mut Option<Vec<String>>,
) -> String {
    let tag = dom.tag(element).to_owned();
    let mut elem_text = if consumes_inline_children(dom, element) {
        collect_inline_text(dom, element, include_formatting, references)
    } else {
        dom.text_or_empty(element).to_owned()
    };
    // a fresh paragraph, item or quote line must not start with block syntax (not in cells)
    if include_formatting && !elem_text.is_empty() && !in_cell && matches!(tag.as_str(), "p" | "quote" | "item") {
        elem_text = escape_block_start(&elem_text);
    }
    if include_formatting && !elem_text.is_empty() {
        match tag.as_str() {
            "article" | "list" | "table" => elem_text = elem_text.trim().to_owned(),
            "head" if !in_cell => elem_text = format!("{} {elem_text}", heading_prefix(dom, element)),
            "del" => elem_text = md_wrap(&elem_text, "~~", "~~"),
            "hi" => {
                let rend = dom.get_or_empty(element, "rend").to_owned();
                match hi_marker(&rend) {
                    Some("`") => elem_text = md_code(&elem_text),
                    Some(marker) => elem_text = md_wrap(&elem_text, marker, marker),
                    None => {
                        if let Some((_, html_tag)) = HI_HTML_TAGS.iter().find(|(key, _)| *key == rend) {
                            elem_text = md_wrap(&elem_text, &format!("<{html_tag}>"), &format!("</{html_tag}>"));
                        }
                    }
                }
            }
            "code" => {
                let line_breaks =
                    dom.iter_tags(element, &["lb"]).into_iter().filter(|lb| *lb != element).collect::<Vec<_>>();
                if elem_text.contains('\n') || !line_breaks.is_empty() {
                    // line breaks inside code are line breaks of the code
                    for lb in line_breaks {
                        elem_text = format!("{elem_text}\n{}", dom.tail_or_empty(lb));
                        dom.remove(lb);
                    }
                    let fence = code_fence(&elem_text, 3);
                    let language = dom.get_or_empty(element, "rend");
                    elem_text = format!("{fence}{language}\n{elem_text}\n{fence}\n");
                } else {
                    elem_text = md_code(&elem_text);
                }
            }
            _ => {}
        }
    }
    if tag == "ref" {
        let stripped = elem_text.trim().to_owned();
        if !stripped.is_empty() {
            let target = dom.get(element, "target").filter(|target| !target.is_empty());
            let link = match (references.as_mut(), target) {
                (None, target) => md_link(&stripped, target, false),
                // a numbered reference: the number of the target's first use
                (Some(references), Some(target)) => {
                    let number = match references.iter().position(|known| known == target) {
                        Some(index) => index + 1,
                        None => {
                            references.push(target.to_owned());
                            references.len()
                        }
                    };
                    format!("{}[{number}]", md_link(&stripped, None, false))
                }
                (Some(_), None) => stripped.clone(),
            };
            elem_text = elem_text.replacen(&stripped, &link, 1);
        }
    }
    if tag == "cell" {
        elem_text = elem_text.trim().to_owned();
        // the cell's text apart from its children
        if !elem_text.is_empty() && !dom.is_empty(element) {
            elem_text.push(' ');
        }
    }
    elem_text
}

/// Append text, without a leading space after a separator.
fn append_spaced(out: &mut Vec<String>, text: &str) {
    let text = if text.starts_with(' ') && after_separator(out) { &text[1..] } else { text };
    if !text.is_empty() {
        out.push(text.to_owned());
    }
}

/// Append the element's tail.
fn append_tail(
    dom: &Dom,
    element: Node,
    out: &mut Vec<String>,
    in_cell: bool,
    in_item: bool,
    include_formatting: bool,
    positions: &mut HashMap<Node, usize>,
) {
    let Some(tail) = dom.tail(element).filter(|tail| !tail.is_empty()).map(str::to_owned) else { return };
    let tag = dom.tag(element).to_owned();
    if include_formatting
        && tag == "list"
        && in_item
        && !in_cell
        && !tail.trim().is_empty()
        && let Some(parent) = dom.parent(element)
    {
        // a blank line and the parent item's indent, else the last sub-item goes on
        let indent = " ".repeat(list_marker(dom, parent, true, positions).chars().count());
        out.push(format!("{KEEP_LINE}\n{indent}{}", tail.trim()));
        return;
    }
    if in_cell || in_item || tag == "list" {
        let mut core = tail.trim_matches(py_isspace).to_owned();
        // the source's separators stay, block elements lost theirs in the extraction
        if !core.is_empty() && (tail.starts_with(py_isspace) || !INLINE_FORMATTABLE.contains(&tag.as_str())) {
            core = format!(" {core}");
        }
        if tail.ends_with(py_isspace) && dom.next(element).is_some_and(|next| INLINE_CARRIED.contains(&dom.tag(next))) {
            core.push(' ');
        }
        append_spaced(out, &escape_cell(&core, in_cell));
        return;
    }
    // a block ends its own line: the source's indentation in its tail is noise
    if NEWLINE_ELEMS.contains(&tag.as_str()) {
        out.push(tail.trim_start().to_owned());
    } else {
        out.push(tail);
    }
}

/// Where the rendering is: inside a cell, an item, the body of a quote.
#[derive(Clone, Copy, Default)]
struct Context {
    in_cell: bool,
    in_item: bool,
    quote_body: bool,
}

/// The element and its children as text (Markdown with `include_formatting`).
fn process_element(
    dom: &mut Dom,
    element: Node,
    out: &mut Vec<String>,
    include_formatting: bool,
    context: Context,
    positions: &mut HashMap<Node, usize>,
    references: &mut Option<Vec<String>>,
) {
    let Context { in_cell, in_item, quote_body } = context;
    let tag = dom.tag(element).to_owned();
    // only a real quotation gets the '>' marker, not preformatted text
    if tag == "quote"
        && include_formatting
        && !in_cell
        && !in_item
        && !quote_body
        && dom.get(element, "rend") != Some("pre")
    {
        process_quote(dom, element, out, positions, references);
        return;
    }
    let in_cell = in_cell || tag == "cell";
    let in_item = in_item || tag == "item";
    if tag == "cell" && dom.previous(element).is_none() {
        out.push("| ".to_owned());
    }
    // a block starts on its own line
    if NEWLINE_ELEMS.contains(&tag.as_str()) && !in_cell && !in_item && !after_separator(out) {
        out.push("\n".to_owned());
    } else if matches!(tag.as_str(), "head" | "p" | "quote" | "table")
        && !last_char(out).chars().next().is_some_and(char::is_whitespace)
        && !after_separator(out)
        && (dom.text(element).is_some_and(|text| !text.is_empty())
            || dom.is_empty(element)
            || !dom.is(dom.children(element)[0], "lb"))
    {
        // flattened into an item or a cell, it still needs a separator
        out.push(" ".to_owned());
    }
    let consumes_children = consumes_inline_children(dom, element);
    let renders_inline = dom.text(element).is_some_and(|text| !text.is_empty()) || consumes_children;
    if tag == "item" && !in_cell && item_needs_marker(dom, element) {
        let marker = list_marker(dom, element, include_formatting, positions);
        out.push(marker);
    }
    // a text of spaces only would split the marker from the content
    if renders_inline && (tag != "item" || consumes_children || text_chars_test(dom.text(element))) {
        let text = element_text(dom, element, include_formatting, in_cell, references);
        out.push(escape_cell(&text, in_cell));
    } else if include_formatting && tag == "head" && !in_cell && !dom.is_empty(element) {
        // a heading that starts with an inline child still needs its prefix
        out.push(format!("{} ", heading_prefix(dom, element)));
    }
    // a sublist starts on its own line
    if tag == "list" && in_item && !matches!(last_char(out), "\n" | "") {
        out.push("\n".to_owned());
    }
    if !consumes_children {
        for child in dom.children(element).to_vec() {
            let context = Context { in_cell, in_item, quote_body: false };
            process_element(dom, child, out, include_formatting, context, positions, references);
        }
    }
    if !renders_inline {
        if tag == "graphic" {
            out.push(escape_cell(&image_markup(dom, element, include_formatting), in_cell));
            if let Some(tail) = dom.tail(element).filter(|tail| !tail.is_empty()) {
                out.push(escape_cell(&format!(" {}", tail.trim()), in_cell));
            }
        } else if NEWLINE_ELEMS.contains(&tag.as_str()) {
            if tag == "row" {
                let cells: Vec<Node> =
                    dom.children(element).iter().copied().filter(|child| dom.is(*child, "cell")).collect();
                if cells.iter().any(|cell| dom.get(*cell, "role") == Some("head")) {
                    out.push(format!("\n|{}\n", "---|".repeat(cells.len())));
                }
            } else if !in_cell && (tag != "lb" || !in_item || !opens_item(dom, element)) {
                // no line break inside a cell, nor one that would split an item's marker from its text
                out.push("\n".to_owned());
            }
        } else if !matches!(tag.as_str(), "cell" | "item") {
            // a textless inline element still carries its tail
            if in_cell || text_chars_test(dom.tail(element)) {
                append_tail(dom, element, out, in_cell, in_item, include_formatting, positions);
            }
            return;
        }
    }
    let last_in_item = in_item && closes_container(dom, element, "item");
    let last_in_cell = in_cell && closes_container(dom, element, "cell");
    if NEWLINE_ELEMS.contains(&tag.as_str()) && !in_cell && !in_item {
        out.push(if include_formatting && tag != "row" { format!("\n{KEEP_LINE}\n") } else { "\n".to_owned() });
    } else if tag == "cell" {
        out.push(" | ".to_owned());
    } else if (matches!(tag.as_str(), "head" | "item") && in_cell && !last_in_cell)
        || (!SPECIAL_FORMATTING.contains(&tag.as_str()) && !last_in_item && !last_in_cell)
    {
        append_spaced(out, " ");
    }
    if tag != "graphic" {
        append_tail(dom, element, out, in_cell, in_item, include_formatting, positions);
    }
    if last_in_item && !in_cell {
        out.push("\n".to_owned());
    }
}

/// A quote on its own, each of its lines marked with '>', its tail after it.
fn process_quote(
    dom: &mut Dom,
    element: Node,
    out: &mut Vec<String>,
    positions: &mut HashMap<Node, usize>,
    references: &mut Option<Vec<String>>,
) {
    if !matches!(last_char(out), "\n" | "") {
        out.push("\n".to_owned());
    }
    let tail = dom.tail(element).map(str::to_owned);
    dom.set_tail(element, None);
    let mut quoted = Vec::new();
    let context = Context { quote_body: true, ..Context::default() };
    process_element(dom, element, &mut quoted, true, context, positions, references);
    dom.set_tail(element, tail);
    // the line rules of sanitize: empty lines go, a paragraph break is a bare '>'
    let mut lines: Vec<String> = Vec::new();
    for line in split_lines(&quoted.concat()).into_iter().filter(|line| !line.is_empty()) {
        if !line.trim_matches(KEEP_LINE).is_empty() {
            lines.push(format!("> {line}"));
        } else if lines.last().is_some_and(|last| last != ">") {
            lines.push(">".to_owned());
        }
    }
    while lines.last().is_some_and(|last| last == ">") {
        lines.pop();
    }
    out.push(lines.join("\n"));
    out.push(format!("\n{KEEP_LINE}\n"));
    append_tail(dom, element, out, false, false, true, positions);
}

/// The tree as plain text, or Markdown with `include_formatting`; "" for no tree.
pub fn xml_to_text(dom: &mut Dom, tree: Option<Node>, include_formatting: bool) -> String {
    xml_to_text_with(dom, tree, include_formatting, &mut None)
}

/// `xml_to_text`, with a table of reference targets (`Some`): its links written as numbered
/// references, the targets of their first use added to the table.
pub fn xml_to_text_with(
    dom: &mut Dom,
    tree: Option<Node>,
    include_formatting: bool,
    references: &mut Option<Vec<String>>,
) -> String {
    let Some(tree) = tree else { return String::new() };
    // double-encoded prose decoded before the Markdown escaping, on a copy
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
    if include_formatting {
        escape_and_convert_math_tree(dom, copy);
        collapse_emphasis(dom, copy, &[]);
        merge_adjacent_hi(dom, copy);
        strip_block_whitespace(dom, copy);
    }
    let mut out = Vec::new();
    let mut positions = HashMap::new();
    process_element(dom, copy, &mut out, include_formatting, Context::default(), &mut positions, references);
    sanitize(&out.concat(), true, false).unwrap_or_default()
}

/// Leading and trailing spaces out of paragraphs, quotes and headings (no meaning in block markdown).
pub fn strip_block_whitespace(dom: &mut Dom, element: Node) {
    for block in dom.iter_tags(element, &["p", "quote", "head"]) {
        if let Some(text) = dom.text(block).filter(|text| !text.is_empty()).map(str::to_owned) {
            let stripped = if dom.is_empty(block) { text.trim() } else { text.trim_start() };
            dom.set_text(block, Some(stripped.to_owned()));
        }
        if let Some(last) = dom.last_child(block)
            && let Some(tail) = dom.tail(last).filter(|tail| !tail.is_empty()).map(str::to_owned)
        {
            dom.set_tail(last, Some(tail.trim_end().to_owned()));
        }
    }
}

/// A string as JSON writes it: quotes, backslashes and control characters escaped, the rest as is.
pub fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", ch as u32);
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// The document as JSON: the text and comments, with the metadata when asked.
pub fn build_json_output(dom: &mut Dom, document: &Document, with_metadata: bool) -> String {
    let text = xml_to_text(dom, document.body, false);
    let comments = xml_to_text(dom, document.commentsbody, false);
    let value = |value: &Option<String>| value.as_deref().map_or_else(|| "null".to_owned(), json_string);
    let mut fields: Vec<(&str, String)> = Vec::new();
    if with_metadata {
        fields.extend([
            ("title", value(&document.title)),
            ("author", value(&document.author)),
            ("hostname", value(&document.hostname)),
            ("date", value(&document.date)),
            ("fingerprint", value(&document.fingerprint)),
            ("id", value(&document.id)),
            ("license", value(&document.license)),
            ("comments", json_string(&comments)),
            ("text", json_string(&text)),
            ("language", value(&document.language)),
            ("image", value(&document.image)),
            ("pagetype", value(&document.pagetype)),
            ("filedate", value(&document.filedate)),
            ("source", value(&document.url)),
            ("source-hostname", value(&document.sitename)),
            ("excerpt", value(&document.description)),
            ("categories", json_string(&document.categories.join(";"))),
            ("tags", json_string(&document.tags.join(";"))),
        ]);
    } else {
        fields.push(("text", json_string(&text)));
        fields.push(("comments", json_string(&comments)));
    }
    let items: Vec<String> = fields.into_iter().map(|(key, value)| format!("{}: {value}", json_string(key))).collect();
    format!("{{{}}}", items.join(", "))
}

/// Only the attributes the outputs keep: the extraction's own, and the language of code blocks.
pub fn clean_attributes(dom: &mut Dom, tree: Node) -> Node {
    for elem in dom.iter(tree) {
        if WITH_ATTRIBUTES.contains(&dom.tag(elem)) {
            let list = dom.is(elem, "list");
            let kept: Vec<(String, String)> = dom
                .attrs(elem)
                .iter()
                .filter(|(key, _)| XML_VALID_ATTRS.contains(&key.as_str()) || (list && key == "start"))
                .cloned()
                .collect();
            dom.set_attrs(elem, kept);
            continue;
        }
        // the language of code blocks and the origin of preformatted text, except in list items
        // whose text is flattened during the extraction
        let keep = dom.is(elem, "code")
            || (is_preformatted(dom, elem)
                && !dom.ancestors(elem).into_iter().any(|ancestor| dom.is(ancestor, "item")));
        let rend = if keep { dom.get(elem, "rend").filter(|rend| !rend.is_empty()).map(str::to_owned) } else { None };
        dom.clear_attrs(elem);
        if let Some(rend) = rend {
            dom.set(elem, "rend", &rend);
        }
    }
    tree
}

/// The metadata fields with a value, lists joined with semicolons.
fn meta_items(document: &Document) -> Vec<(&'static str, String)> {
    META_ATTRIBUTES
        .iter()
        .filter_map(|attribute| {
            let value = match *attribute {
                "categories" => Some(document.categories.join(";")),
                "tags" => Some(document.tags.join(";")),
                other => text_field(document, other).map(str::to_owned),
            };
            value.filter(|value| !value.is_empty()).map(|value| (*attribute, value))
        })
        .collect()
}

fn text_field<'a>(document: &'a Document, name: &str) -> Option<&'a str> {
    match name {
        "title" => document.title.as_deref(),
        "author" => document.author.as_deref(),
        "url" => document.url.as_deref(),
        "hostname" => document.hostname.as_deref(),
        "description" => document.description.as_deref(),
        "sitename" => document.sitename.as_deref(),
        "date" => document.date.as_deref(),
        "fingerprint" => document.fingerprint.as_deref(),
        "id" => document.id.as_deref(),
        "license" => document.license.as_deref(),
        "language" => document.language.as_deref(),
        "image" => document.image.as_deref(),
        "pagetype" => document.pagetype.as_deref(),
        "filedate" => document.filedate.as_deref(),
        _ => None,
    }
}

/// The XML output tree: `doc` with the metadata as attributes, `main` and `comments`.
pub fn build_xml_output(dom: &mut Dom, document: &Document) -> Node {
    let output = dom.element("doc");
    for (attribute, value) in meta_items(document) {
        dom.set(output, attribute, &value);
    }
    let body = document.body.unwrap_or_else(|| dom.element("body"));
    dom.set_tag(body, "main");
    let body = clean_attributes(dom, body);
    dom.append(output, body);
    let comments = document.commentsbody.unwrap_or_else(|| dom.element("body"));
    dom.set_tag(comments, "comments");
    let comments = clean_attributes(dom, comments);
    dom.append(output, comments);
    output
}

/// The XML or XML-TEI output: conformed, cleaned, indented.
pub fn control_xml_output(dom: &mut Dom, document: &mut Document, options: &Options) -> String {
    let body = document.body.unwrap_or_else(|| dom.element("body"));
    document.body = Some(body);
    strip_double_tags(dom, body);
    remove_empty_elements(dom, body);
    let output =
        if options.format == Format::Xml { build_xml_output(dom, document) } else { build_tei_output(dom, document) };
    sanitize_tree(dom, output);
    remove_blank_text(dom, output);
    dom.to_pretty_xml(output).trim().to_owned()
}

/// Text an XML parser reads as blank: spaces, tabs and line feeds (a carriage return is written
/// as a character reference, which is not blank).
fn is_blank(text: &str) -> bool {
    text.chars().all(|ch| matches!(ch, ' ' | '\t' | '\n'))
}

/// The tree as the XML parser with `remove_blank_text` reads it back once written: empty texts
/// gone, and in each element the blank texts before its first other one, except a blank text that
/// is the element's whole content. Once an element has held text, its blank texts stay.
pub fn remove_blank_text(dom: &mut Dom, tree: Node) {
    for elem in dom.iter(tree) {
        if dom.text(elem).is_some_and(str::is_empty) {
            dom.set_text(elem, None);
        }
        if dom.tail(elem).is_some_and(str::is_empty) {
            dom.set_tail(elem, None);
        }
    }
    for elem in dom.iter(tree) {
        let mut held_text = false;
        if let Some(text) = dom.text(elem) {
            if !is_blank(text) {
                held_text = true;
            } else if !dom.is_empty(elem) {
                dom.set_text(elem, None);
            }
        }
        for child in dom.children(elem).to_vec() {
            if let Some(tail) = dom.tail(child) {
                if !is_blank(tail) {
                    held_text = true;
                } else if !held_text {
                    dom.set_tail(child, None);
                }
            }
        }
    }
}

/// The CSV output: one row of metadata and texts, tab-separated.
pub fn xml_to_csv(dom: &mut Dom, document: &Document, include_formatting: bool) -> String {
    let null = "null";
    let text = xml_to_text(dom, document.body, include_formatting);
    let comments = xml_to_text(dom, document.commentsbody, include_formatting);
    let field = |value: Option<&str>| value.filter(|value| !value.is_empty()).unwrap_or(null).to_owned();
    let row = [
        field(document.url.as_deref()),
        field(document.id.as_deref()),
        field(document.fingerprint.as_deref()),
        field(document.hostname.as_deref()),
        field(document.title.as_deref()),
        field(document.image.as_deref()),
        field(document.date.as_deref()),
        field(Some(&text)),
        field(Some(&comments)),
        field(document.license.as_deref()),
        field(document.pagetype.as_deref()),
        field(document.author.as_deref()),
        field(document.description.as_deref()),
        field(document.sitename.as_deref()),
        field(Some(&document.categories.join(";"))),
        field(Some(&document.tags.join(";"))),
        field(document.language.as_deref()),
        field(document.filedate.as_deref()),
    ];
    let quoted: Vec<String> = row
        .iter()
        .map(|value| {
            if value.contains(['\t', '"', '\r', '\n']) {
                format!("\"{}\"", value.replace('"', "\"\""))
            } else {
                value.clone()
            }
        })
        .collect();
    format!("{}\r\n", quoted.join("\t"))
}

// ---- TEI ----

/// The version written in the TEI header's application.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Whether the tree is a valid TEI document (against the TEI corpus DTD).
pub fn validate_tei(dom: &Dom, tree: Node) -> bool {
    crate::dtd::TEI_DTD.validate(dom, tree)
}

/// The TEI output tree, conformed.
pub fn build_tei_output(dom: &mut Dom, document: &Document) -> Node {
    let tree = write_teitree(dom, document);
    check_tei(dom, tree, document.url.as_deref())
}

/// The extracted text and comments in a TEI document.
pub fn write_teitree(dom: &mut Dom, document: &Document) -> Node {
    let tei = dom.element("TEI");
    dom.set(tei, "xmlns", "http://www.tei-c.org/ns/1.0");
    write_fullheader(dom, tei, document);
    let text = dom.sub_element(tei, "text");
    let textbody = dom.sub_element(text, "body");
    for (body, kind) in [(document.body, "entry"), (document.commentsbody, "comments")] {
        let body = body.unwrap_or_else(|| dom.element("body"));
        let body = clean_attributes(dom, body);
        dom.set_tag(body, "div");
        dom.set(body, "type", kind);
        dom.append(textbody, body);
    }
    tei
}

/// The publisher of the TEI header: the site name with its host, or one of them.
fn publisher_string(document: &Document) -> String {
    let strip_www = |value: &str| value.strip_prefix("www.").map(str::to_owned).unwrap_or_else(|| value.to_owned());
    match (
        document.hostname.as_deref().filter(|h| !h.is_empty()),
        document.sitename.as_deref().filter(|s| !s.is_empty()),
    ) {
        (Some(hostname), Some(sitename))
            if strip_www(&sitename.trim().to_lowercase()) != strip_www(&hostname.to_lowercase()) =>
        {
            format!("{} ({hostname})", sitename.trim())
        }
        (Some(hostname), _) => hostname.to_owned(),
        (None, Some(sitename)) => sitename.to_owned(),
        (None, None) => "N/A".to_owned(),
    }
}

fn sub_text(dom: &mut Dom, parent: Node, tag: &str, attrs: &[(&str, &str)], text: Option<&str>) -> Node {
    let elem = dom.sub_element(parent, tag);
    for (key, value) in attrs {
        dom.set(elem, key, value);
    }
    dom.set_text(elem, text.map(str::to_owned));
    elem
}

/// The TEI header of the document's metadata.
pub fn write_fullheader(dom: &mut Dom, tei: Node, document: &Document) -> Node {
    let header = dom.sub_element(tei, "teiHeader");
    let filedesc = dom.sub_element(header, "fileDesc");
    let titlestmt = dom.sub_element(filedesc, "titleStmt");
    sub_text(dom, titlestmt, "title", &[("type", "main")], document.title.as_deref());
    if let Some(author) = document.author.as_deref().filter(|author| !author.is_empty()) {
        sub_text(dom, titlestmt, "author", &[], Some(author));
    }
    let publicationstmt = dom.sub_element(filedesc, "publicationStmt");
    let publisher = publisher_string(document);
    if let Some(license) = document.license.as_deref().filter(|license| !license.is_empty()) {
        sub_text(dom, publicationstmt, "publisher", &[], Some(&publisher));
        let availability = dom.sub_element(publicationstmt, "availability");
        sub_text(dom, availability, "p", &[], Some(license));
    } else {
        // an empty paragraph for conformity
        dom.sub_element(publicationstmt, "p");
    }
    let notesstmt = dom.sub_element(filedesc, "notesStmt");
    if let Some(id) = document.id.as_deref().filter(|id| !id.is_empty()) {
        sub_text(dom, notesstmt, "note", &[("type", "id")], Some(id));
    }
    sub_text(dom, notesstmt, "note", &[("type", "fingerprint")], document.fingerprint.as_deref());
    if let Some(image) = document.image.as_deref().filter(|image| !image.is_empty()) {
        sub_text(dom, notesstmt, "note", &[("type", "image")], Some(image));
    }
    if let Some(pagetype) = document.pagetype.as_deref().filter(|pagetype| !pagetype.is_empty()) {
        sub_text(dom, notesstmt, "note", &[("type", "pagetype")], Some(pagetype));
    }
    let sourcedesc = dom.sub_element(filedesc, "sourceDesc");
    let source_bibl = dom.sub_element(sourcedesc, "bibl");
    let sigle: Vec<&str> = [document.sitename.as_deref(), document.date.as_deref()]
        .into_iter()
        .flatten()
        .filter(|value| !value.is_empty())
        .collect();
    let sigle = sigle.join(", ");
    let bibl: Vec<&str> = [document.title.as_deref(), Some(sigle.as_str())]
        .into_iter()
        .flatten()
        .filter(|value| !value.is_empty())
        .collect();
    dom.set_text(source_bibl, Some(bibl.join(", ")));
    sub_text(dom, sourcedesc, "bibl", &[("type", "sigle")], Some(&sigle));
    let biblfull = dom.sub_element(sourcedesc, "biblFull");
    let full_titlestmt = dom.sub_element(biblfull, "titleStmt");
    sub_text(dom, full_titlestmt, "title", &[("type", "main")], document.title.as_deref());
    if let Some(author) = document.author.as_deref().filter(|author| !author.is_empty()) {
        sub_text(dom, full_titlestmt, "author", &[], Some(author));
    }
    let full_publicationstmt = dom.sub_element(biblfull, "publicationStmt");
    sub_text(dom, full_publicationstmt, "publisher", &[], Some(&publisher));
    if let Some(url) = document.url.as_deref().filter(|url| !url.is_empty()) {
        sub_text(dom, full_publicationstmt, "ptr", &[("type", "URL"), ("target", url)], None);
    }
    sub_text(dom, full_publicationstmt, "date", &[], document.date.as_deref());
    let profiledesc = dom.sub_element(header, "profileDesc");
    let abstract_elem = dom.sub_element(profiledesc, "abstract");
    sub_text(dom, abstract_elem, "p", &[], document.description.as_deref());
    if let Some(language) = document.language.as_deref().filter(|language| !language.is_empty()) {
        let langusage = dom.sub_element(profiledesc, "langUsage");
        sub_text(dom, langusage, "language", &[("ident", language)], Some(language));
    }
    if !document.categories.is_empty() || !document.tags.is_empty() {
        let textclass = dom.sub_element(profiledesc, "textClass");
        let keywords = dom.sub_element(textclass, "keywords");
        for category in &document.categories {
            sub_text(dom, keywords, "term", &[("type", "categories")], Some(category));
        }
        for tag in &document.tags {
            sub_text(dom, keywords, "term", &[("type", "tags")], Some(tag));
        }
    }
    let creation = dom.sub_element(profiledesc, "creation");
    sub_text(dom, creation, "date", &[("type", "download")], document.filedate.as_deref());
    let encodingdesc = dom.sub_element(header, "encodingDesc");
    let appinfo = dom.sub_element(encodingdesc, "appInfo");
    let application = sub_text(dom, appinfo, "application", &[("version", VERSION), ("ident", "Trafilatura")], None);
    sub_text(dom, application, "label", &[], Some("Trafilatura"));
    sub_text(dom, application, "ptr", &[("target", "https://github.com/adbar/trafilatura")], None);
    header
}

/// The TEI tree conformed: headings as `ab`, loose line breaks as paragraphs, other elements merged
/// into their parent, attributes outside TEI's dropped.
pub fn check_tei(dom: &mut Dom, tree: Node, url: Option<&str>) -> Node {
    let _ = url;
    let mut walk = LiveIter::with_self(dom, tree, &["head"]);
    while let Some(mut elem) = walk.next(dom) {
        dom.set_tag(elem, "ab");
        dom.set(elem, "type", "header");
        let Some(parent) = dom.parent(elem) else { continue };
        if !dom.is_empty(elem) {
            let new_elem = tei_handle_complex_head(dom, elem);
            replace(dom, elem, new_elem);
            elem = new_elem;
        }
        if dom.is(parent, "p") {
            move_element_one_level_up(dom, elem);
        }
    }
    // a line break under a div holding text is a paragraph
    for elem in tei_body_elements(dom, tree) {
        if dom.is(elem, "lb")
            && dom.parent(elem).is_some_and(|parent| dom.is(parent, "div"))
            && dom.tail(elem).is_some_and(|tail| !tail.trim().is_empty())
        {
            let tail = dom.tail(elem).map(str::to_owned);
            dom.set_tag(elem, "p");
            dom.set_text(elem, tail);
            dom.set_tail(elem, None);
        }
    }
    // the elements that are not valid merged first, their text and children go to the parent
    for elem in tei_body_elements(dom, tree) {
        if !TEI_VALID_TAGS.contains(&dom.tag(elem)) {
            merge_with_parent(dom, elem, false);
        }
    }
    for elem in tei_body_elements(dom, tree) {
        let tag = dom.tag(elem).to_owned();
        if TEI_REMOVE_TAIL.contains(&tag.as_str()) {
            handle_unwanted_tails(dom, elem);
        } else if tag == "div" {
            handle_text_content_of_div_nodes(dom, elem);
            wrap_unwanted_siblings_of_div(dom, elem);
        } else if TEI_DIV_SIBLINGS.contains(&tag.as_str())
            && dom.parent(elem).is_some_and(|parent| dom.is(parent, "div"))
        {
            // e.g. text left behind by a merged element
            handle_unwanted_tails(dom, elem);
        } else if tag == "graphic" && dom.has(elem, "src") {
            // TEI points to the image with url
            let src = dom.remove_attr(elem, "src").unwrap_or_default();
            dom.set(elem, "url", &src);
        }
        let kept: Vec<(String, String)> =
            dom.attrs(elem).iter().filter(|(key, _)| TEI_VALID_ATTRS.contains(&key.as_str())).cloned().collect();
        dom.set_attrs(elem, kept);
    }
    tree
}

/// The elements under `text/body`, in document order.
fn tei_body_elements(dom: &Dom, tree: Node) -> Vec<Node> {
    let bodies: Vec<Node> = dom
        .iter(tree)
        .into_iter()
        .filter(|elem| dom.is(*elem, "body") && dom.parent(*elem).is_some_and(|parent| dom.is(parent, "text")))
        .collect();
    let mut found = Vec::new();
    for body in bodies {
        for elem in dom.descendants(body) {
            if !found.contains(&elem) {
                found.push(elem);
            }
        }
    }
    found
}

/// Put `new` where `old` is (the old one leaves the tree).
fn replace(dom: &mut Dom, old: Node, new: Node) {
    let Some(parent) = dom.parent(old) else { return };
    let index = dom.index(old).expect("a child");
    let tail = dom.tail(new).map(str::to_owned);
    dom.remove(old);
    dom.insert(parent, index, new);
    dom.set_tail(new, tail);
}

/// Loose text in a div within paragraphs.
fn handle_text_content_of_div_nodes(dom: &mut Dom, element: Node) {
    if let Some(text) = dom.text(element).filter(|text| !text.trim().is_empty()).map(str::to_owned) {
        let first = dom.first_child(element).filter(|first| dom.is(*first, "p"));
        match first {
            Some(first) => {
                let joined = format!("{text} {}", dom.text_or_empty(first)).trim().to_owned();
                dom.set_text(first, Some(joined));
            }
            None => {
                let paragraph = dom.element("p");
                dom.set_text(paragraph, Some(text));
                dom.insert(element, 0, paragraph);
            }
        }
        dom.set_text(element, None);
    }
    if let Some(tail) = dom.tail(element).filter(|tail| !tail.trim().is_empty()).map(str::to_owned) {
        let last = dom.last_child(element).filter(|last| dom.is(*last, "p"));
        match last {
            Some(last) => {
                let joined = format!("{} {tail}", dom.text_or_empty(last)).trim().to_owned();
                dom.set_text(last, Some(joined));
            }
            None => {
                let paragraph = dom.element("p");
                dom.set_text(paragraph, Some(tail));
                dom.append(element, paragraph);
            }
        }
        dom.set_tail(element, None);
    }
}

/// The tail of a p or ab: into the paragraph, or a paragraph after the ab.
fn handle_unwanted_tails(dom: &mut Dom, element: Node) {
    // a blank tail stays, empty
    let tail = dom.tail(element).map(|tail| tail.trim_matches(py_isspace).to_owned());
    dom.set_tail(element, tail.clone());
    let Some(tail) = tail.filter(|tail| !tail.is_empty()) else { return };
    if dom.is(element, "p") {
        let joined: Vec<String> = [dom.text(element).filter(|text| !text.is_empty()).map(str::to_owned), Some(tail)]
            .into_iter()
            .flatten()
            .collect();
        dom.set_text(element, Some(joined.join(" ")));
    } else {
        let sibling = dom.element("p");
        dom.set_text(sibling, Some(tail));
        dom.add_next(element, sibling);
    }
    dom.set_tail(element, None);
}

/// A heading's paragraphs as line breaks in an ab.
fn tei_handle_complex_head(dom: &mut Dom, element: Node) -> Node {
    let new_element = dom.element("ab");
    let attrs = dom.attrs(element).to_vec();
    dom.set_attrs(new_element, attrs);
    // a <p> child starts a new line below, the space before an inline child separates two words
    let starts_with_p = dom.first_child(element).is_some_and(|first| dom.is(first, "p"));
    let text = dom
        .text(element)
        .map(|text| if starts_with_p { text.trim() } else { text.trim_start() }.to_owned())
        .filter(|text| !text.is_empty());
    dom.set_text(new_element, text);
    for child in dom.children(element).to_vec() {
        if dom.is(child, "p") {
            if !dom.is_empty(new_element) || dom.text(new_element).is_some_and(|text| !text.is_empty()) {
                // a line break when the ab has no children, or its last one has a tail
                if dom.is_empty(new_element)
                    || dom
                        .last_child(new_element)
                        .is_some_and(|last| dom.tail(last).is_some_and(|tail| !tail.is_empty()))
                {
                    dom.sub_element(new_element, "lb");
                }
                let last = dom.last_child(new_element).expect("a child");
                let text = dom.text(child).map(str::to_owned);
                dom.set_tail(last, text);
            } else {
                let text = dom.text(child).map(str::to_owned);
                dom.set_text(new_element, text);
            }
        } else {
            dom.append(new_element, child);
        }
    }
    if let Some(tail) = dom.tail(element).map(|tail| tail.trim().to_owned()).filter(|tail| !tail.is_empty()) {
        dom.set_tail(new_element, Some(tail));
    }
    new_element
}

/// Each run of block siblings after a div in a div of its own.
fn wrap_unwanted_siblings_of_div(dom: &mut Dom, div: Node) {
    let mut runs: Vec<Vec<Node>> = vec![Vec::new()];
    for sibling in dom.following_siblings(div) {
        if dom.is(sibling, "div") {
            break;
        }
        if TEI_DIV_SIBLINGS.contains(&dom.tag(sibling)) {
            runs.last_mut().expect("a run").push(sibling);
        } else if !runs.last().expect("a run").is_empty() {
            runs.push(Vec::new());
        }
    }
    for run in runs.into_iter().filter(|run| !run.is_empty()) {
        let wrapper = dom.element("div");
        dom.add_previous(run[0], wrapper);
        for elem in run {
            dom.append(wrapper, elem);
        }
    }
}

/// A heading in a paragraph moved after it; what follows it goes in a new paragraph.
fn move_element_one_level_up(dom: &mut Dom, element: Node) {
    let Some(parent) = dom.parent(element) else { return };
    let Some(grand_parent) = dom.parent(parent) else { return };
    let new_elem = dom.element("p");
    for sibling in dom.following_siblings(element) {
        dom.append(new_elem, sibling);
    }
    dom.add_next(parent, element);
    if let Some(tail) = dom.tail(element).map(|tail| tail.trim().to_owned()).filter(|tail| !tail.is_empty()) {
        dom.set_text(new_elem, Some(tail));
        dom.set_tail(element, None);
    }
    if let Some(tail) = dom.tail(parent).map(|tail| tail.trim().to_owned()).filter(|tail| !tail.is_empty()) {
        dom.set_tail(new_elem, Some(tail));
        dom.set_tail(parent, None);
    }
    if !dom.is_empty(new_elem) || dom.text(new_elem).is_some() || dom.tail(new_elem).is_some() {
        dom.add_next(element, new_elem);
    }
    if dom.is_empty(parent) && dom.text(parent).is_none_or(str::is_empty) {
        dom.remove(parent);
    }
    let _ = grand_parent;
}

// ---- HTML ----

/// The HTML element of an output element.
fn html_tag(dom: &Dom, elem: Node) -> Option<String> {
    let tag = match dom.tag(elem) {
        "list" => if dom.get(elem, "rend") == Some("ol") { "ol" } else { "ul" }.to_owned(),
        "item" => "li".to_owned(),
        "code" => "pre".to_owned(),
        "quote" => "blockquote".to_owned(),
        "head" => {
            let rend = dom.get(elem, "rend").unwrap_or("h3");
            let level = rend.get(1..).and_then(|level| level.trim().parse::<i64>().ok()).unwrap_or(3);
            format!("h{level}")
        }
        "lb" => "br".to_owned(),
        "graphic" => "img".to_owned(),
        "ref" => "a".to_owned(),
        "hi" => match dom.get(elem, "rend").unwrap_or("#i") {
            "#b" => "strong",
            "#u" => "u",
            "#t" => "var",
            "#sub" => "sub",
            "#sup" => "sup",
            _ => "i",
        }
        .to_owned(),
        "row" => "tr".to_owned(),
        "cell" => if dom.get(elem, "role") == Some("head") { "th" } else { "td" }.to_owned(),
        _ => return None,
    };
    Some(tag)
}

/// The output tree as simplified HTML, in an `html` root.
pub fn convert_to_html(dom: &mut Dom, tree: Node) -> Node {
    for elem in dom.iter(tree) {
        let Some(tag) = html_tag(dom, elem) else { continue };
        dom.set_tag(elem, &tag);
        if tag == "a" {
            let target = dom.remove_attr(elem, "target").unwrap_or_default();
            dom.set(elem, "href", &target);
        } else if tag != "img" {
            // images keep src, alt and title, ordered lists their start
            let start = if tag == "ol" { dom.get(elem, "start").map(str::to_owned) } else { None };
            dom.clear_attrs(elem);
            if let Some(start) = start.filter(|start| !start.is_empty()) {
                dom.set(elem, "start", &start);
            }
        }
    }
    dom.set_tag(tree, "body");
    let root = dom.element("html");
    dom.append(root, tree);
    root
}

/// The document as HTML, with the metadata in the head when asked.
pub fn build_html_output(dom: &mut Dom, document: &Document, with_metadata: bool) -> String {
    let body = document.body.map(|body| dom.deep_copy(body)).unwrap_or_else(|| dom.element("body"));
    dom.set_tail(body, None);
    let body = remove_empty_elements(dom, body);
    let comments = document.commentsbody.map(|comments| dom.deep_copy(comments)).unwrap_or_else(|| dom.element("body"));
    dom.set_tail(comments, None);
    let comments = remove_empty_elements(dom, comments);
    if !dom.is_empty(comments) || dom.text(comments).is_some_and(|text| !text.trim().is_empty()) {
        dom.set_tag(comments, "section");
        dom.set(comments, "class", "comments");
        dom.append(body, comments);
    }
    let html = convert_to_html(dom, body);
    if with_metadata {
        let head = dom.element("head");
        for (item, value) in meta_items(document) {
            let meta = dom.sub_element(head, "meta");
            dom.set(meta, "name", item);
            dom.set(meta, "content", &value);
        }
        dom.insert(html, 0, head);
    }
    dom.to_pretty_xml(html).trim().to_owned()
}

#[cfg(test)]
mod tests;
