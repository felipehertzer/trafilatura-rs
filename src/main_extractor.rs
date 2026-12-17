//! The main extractor: the frame that holds the story, the elements in it converted and probed,
//! and the wild text recovered from the rest of the page when the frame gives too little.
//!
//! Not yet: tables (the callers so far leave them out), comments.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::htmlprocessing::{
    delete_by_link_density, handle_textnode, link_density_test_tables, link_text_share, page_link_texts, process_node,
    prune_related_lists, prune_trailing_calls, prune_unwanted_nodes,
};
use crate::pattern::Pattern;
use crate::settings::{
    DEDUPE_SCAN_CAP, ESCALATION_MAX_LENGTH, Focus, INLINE_CARRIED, INLINE_CONSUMING, INLINE_FORMATTABLE,
    MIN_DUPLICATE_LENGTH, Options, TAG_CATALOG,
};
use crate::tree::{Dom, LiveIter, Node};
use crate::utils::{
    FORMATTING_PROTECTED, SPACING_PROTECTED, char_len, image_src, py_isspace, safe_relative_url, sanitize_tree,
    text_chars_test, trim,
};
use crate::xmlout::{delete_element, separates_inline, strip_block_whitespace};
use crate::xpath::XPath;
use crate::xpaths::{
    BODY_XPATH, COMMENTS_DISCARD_XPATH, COMMENTS_DIV_TEXT_XPATH, COMMENTS_XPATH, DISCARD_IMAGE_ELEMENTS,
    OVERALL_DISCARD_XPATH, PRECISION_DISCARD_XPATH, TEASER_DISCARD_XPATH,
};

/// Internal attributes carried onto a rewired element.
const KEEP_ATTRS: &[&str] = &["rend", "role", "target", "src", "alt", "title"];
/// Blocks rebuilt as new elements, which leave the source tail behind.
const REBUILT_BLOCKS: &[&str] = &["code", "quote", "list", "table"];
const NOT_AT_THE_END: &[&str] = &["head", "ref"];
/// A frame whose text is this much the text of links to other pages is a list of them (a tag
/// column, a menu, a list of headlines), not the article: real link posts and show notes measure well
/// below.
const LINK_LIST_FRAME_SHARE: f64 = 0.9;
/// Marks a list recovered after a colon paragraph.
pub const DEFERRED_ATTR: &str = "deferred";

static CODE_LANGUAGE: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"^[\w+#.-]+$"));

/// The set of tags a quote's paragraphs may hold.
fn quote_tags() -> HashSet<String> {
    TAG_CATALOG.iter().chain(["ref", "graphic"].iter()).map(|tag| (*tag).to_owned()).collect()
}

/// An element's text for the dedup checks: its texts joined as they are, then trimmed.
pub fn elem_text(dom: &Dom, element: Node) -> String {
    trim(&dom.itertext(element).concat())
}

fn wraps_inline(dom: &Dom, element: Node) -> bool {
    !dom.is_empty(element)
        && (dom.is(element, "ref")
            || dom.children(element).iter().any(|child| INLINE_CARRIED.contains(&dom.tag(*child))))
}

fn mark_done(dom: &mut Dom, node: Node) {
    dom.set_tag(node, "done");
}

pub fn handle_titles(dom: &mut Dom, element: Node, options: &Options) -> Option<Node> {
    let title = if dom.is_empty(element) {
        process_node(dom, element, options)
    } else {
        let title = dom.deep_copy(element);
        dom.strip_elements(title, |tag| tag == "done", true);
        for child in dom.descendants(element) {
            mark_done(dom, child);
        }
        for graphic in dom.iter_tags(title, &["graphic"]) {
            if let Some(image) = handle_image(dom, graphic, Some(options)) {
                let attrs = dom.attrs(image).to_vec();
                dom.set_attrs(graphic, attrs);
            }
        }
        Some(title)
    };
    title.filter(|title| is_text_element(dom, Some(*title)))
}

pub fn handle_formatting(dom: &mut Dom, element: Node, options: &Options) -> Option<Node> {
    let formatting = process_node(dom, element, options)?;
    if dom.parent(element).is_some_and(|parent| FORMATTING_PROTECTED.contains(&dom.tag(parent))) {
        return Some(formatting);
    }
    let wrapper = dom.element("p");
    dom.append(wrapper, formatting);
    Some(wrapper)
}

fn process_nested_elements(dom: &mut Dom, child: Node, new_child: Node, options: &Options) {
    let text = dom.text(child).map(str::to_owned);
    dom.set_text(new_child, text);
    let mut iter = LiveIter::descendants(dom, child, &[]);
    while let Some(sub) = iter.next(dom) {
        let tag = dom.tag(sub).to_owned();
        if tag == "list" {
            let processed = handle_lists(dom, sub, options);
            append_block(dom, new_child, processed, sub);
        } else if tag == "p" && !dom.is_empty(sub) {
            let processed = handle_paragraphs(dom, sub, &quote_tags(), options);
            append_block(dom, new_child, processed, sub);
        } else if tag == "graphic" {
            let processed = handle_image(dom, sub, Some(options));
            append_block(dom, new_child, processed, sub);
        } else if INLINE_CARRIED.contains(&tag.as_str()) {
            define_newelem(dom, Some(sub), new_child, true);
        } else {
            if !dom.is_empty(sub) && text_chars_test(dom.tail(sub)) {
                let last = dom.last_child(sub).expect("children");
                let joined = format!("{}{}", dom.tail_or_empty(last), dom.tail_or_empty(sub));
                dom.set_tail(last, Some(joined));
                dom.set_tail(sub, None);
            }
            let processed = handle_textnode(dom, sub, options, false, false);
            define_newelem(dom, processed, new_child, false);
        }
        mark_done(dom, sub);
    }
}

/// Append a processed block with the source tail, or keep that tail as text after the parent's
/// content.
fn append_block(dom: &mut Dom, parent: Node, processed: Option<Node>, source: Node) {
    if let Some(processed) = processed {
        let tail = dom.tail(source).map(str::to_owned);
        dom.set_tail(processed, tail);
        dom.append(parent, processed);
        return;
    }
    let Some(tail) = dom.tail(source).filter(|tail| text_chars_test(Some(tail))).map(str::to_owned) else { return };
    let last = dom.last_child(parent);
    let before = match last {
        None => dom.text_or_empty(parent).to_owned(),
        Some(last) => dom.tail_or_empty(last).to_owned(),
    };
    let mut tail = tail;
    if !dom.is(source, "graphic")
        && (!before.is_empty() || last.is_some())
        && !before.chars().last().is_some_and(char::is_whitespace)
        && !tail.chars().next().is_some_and(char::is_whitespace)
    {
        tail = format!(" {tail}");
    }
    let joined = format!("{before}{tail}");
    match last {
        None => dom.set_text(parent, Some(joined)),
        Some(last) => dom.set_tail(last, Some(joined)),
    }
}

fn update_elem_rendition(dom: &mut Dom, elem: Node, new_elem: Node) {
    if let Some(rend) = dom.get(elem, "rend").filter(|rend| !rend.is_empty()).map(str::to_owned) {
        dom.set(new_elem, "rend", &rend);
    }
}

fn is_text_element(dom: &Dom, elem: Option<Node>) -> bool {
    elem.is_some_and(|elem| text_chars_test(Some(&dom.itertext(elem).concat())))
}

fn copy_attrs(dom: &mut Dom, source: Node, target: Node) {
    for (key, value) in dom.attrs(source).to_vec() {
        if KEEP_ATTRS.contains(&key.as_str()) {
            dom.set(target, &key, &value);
        }
    }
}

/// A new child of `orig` made from `processed`, with its inline children when `keep_children`.
fn define_newelem(dom: &mut Dom, processed: Option<Node>, orig: Node, keep_children: bool) {
    let Some(processed) = processed else { return };
    let tag = dom.tag(processed).to_owned();
    let child = dom.sub_element(orig, &tag);
    let (text, tail) = (dom.text(processed).map(str::to_owned), dom.tail(processed).map(str::to_owned));
    dom.set_text(child, text);
    dom.set_tail(child, tail);
    copy_attrs(dom, processed, child);
    if keep_children {
        for sub in dom.children(processed).to_vec() {
            if INLINE_CARRIED.contains(&dom.tag(sub)) || dom.is(sub, "lb") {
                define_newelem(dom, Some(sub), child, true);
                for carried in dom.iter(sub) {
                    mark_done(dom, carried);
                }
            }
        }
    }
}

pub fn handle_lists(dom: &mut Dom, element: Node, options: &Options) -> Option<Node> {
    let tag = dom.tag(element).to_owned();
    let processed = dom.element(&tag);
    let mut start: i64 = dom.get(element, "start").and_then(|start| start.parse().ok()).unwrap_or(1);
    if text_chars_test(dom.text(element)) {
        let item = dom.sub_element(processed, "item");
        let text = dom.text(element).map(str::to_owned);
        dom.set_text(item, text);
        // an explicit start keeps the source numbers of the real items, a default list shifts them
        if start > 1 {
            start -= 1;
        }
    }
    let mut iter = LiveIter::descendants(dom, element, &["item"]);
    while let Some(child) = iter.next(dom) {
        if dom.is(child, "done") {
            continue;
        }
        let new_child = dom.element("item");
        if dom.is_empty(child) {
            if let Some(processed_child) = process_node(dom, child, options) {
                let parts: Vec<&str> = [dom.text(processed_child), dom.tail(processed_child)]
                    .into_iter()
                    .flatten()
                    .filter(|part| !part.is_empty())
                    .collect();
                let joined = parts.join(" ");
                dom.set_text(new_child, Some(joined));
            }
        } else {
            process_nested_elements(dom, child, new_child, options);
            if text_chars_test(dom.tail(child)) && !dom.is_empty(new_child) {
                let last = dom.last_child(new_child).expect("children");
                let tail = dom.tail_or_empty(child).to_owned();
                let joined =
                    if text_chars_test(dom.tail(last)) { format!("{} {tail}", dom.tail_or_empty(last)) } else { tail };
                dom.set_tail(last, Some(joined));
            }
        }
        if is_text_element(dom, Some(new_child)) || !dom.iter_tags(new_child, &["graphic"]).is_empty() {
            update_elem_rendition(dom, child, new_child);
            dom.append(processed, new_child);
        }
        mark_done(dom, child);
    }
    mark_done(dom, element);
    if is_text_element(dom, Some(processed)) {
        update_elem_rendition(dom, element, processed);
        if start != 1 {
            dom.set(processed, "start", &start.to_string());
        }
        return Some(processed);
    }
    None
}

fn is_code_block_element(dom: &Dom, element: Node) -> bool {
    if dom.get(element, "lang").is_some_and(|lang| !lang.is_empty()) || dom.is(element, "code") {
        return true;
    }
    if let Some(parent) = dom.parent(element) {
        let class = dom.get_or_empty(parent, "class");
        if class.contains("highlight") || class.contains("codehilite") {
            return true;
        }
    }
    let code = dom.children(element).iter().copied().find(|child| dom.is(*child, "code"));
    code.is_some_and(|code| {
        dom.len(element) == 1
            && dom.text_or_empty(element).trim().is_empty()
            && dom.tail_or_empty(code).trim().is_empty()
    })
}

fn code_block_language(dom: &Dom, element: Node) -> Option<String> {
    let inner = dom.descendants(element).into_iter().find(|sub| dom.is(*sub, "code"));
    let candidates: Vec<Node> = std::iter::once(element).chain(inner).collect();
    let mut hints: Vec<String> = candidates
        .iter()
        .flat_map(|candidate| {
            dom.get_or_empty(*candidate, "class")
                .split_whitespace()
                .filter_map(|token| token.strip_prefix("language-").map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .collect();
    hints.extend(candidates.iter().map(|candidate| dom.get_or_empty(*candidate, "lang").to_owned()));
    hints.into_iter().find(|hint| CODE_LANGUAGE.is_match(hint))
}

pub fn handle_code_blocks(dom: &mut Dom, element: Node) -> Node {
    let language = code_block_language(dom, element);
    let processed = dom.deep_copy(element);
    for child in dom.iter(element) {
        mark_done(dom, child);
    }
    dom.set_tag(processed, "code");
    for code in dom.iter_tags(processed, &["code"]) {
        dom.clear_attrs(code);
        if let Some(language) = &language {
            dom.set(code, "rend", language);
        }
    }
    processed
}

pub fn handle_quotes(dom: &mut Dom, element: Node, options: &Options) -> Option<Node> {
    if is_code_block_element(dom, element) {
        return Some(handle_code_blocks(dom, element));
    }
    let tag = dom.tag(element).to_owned();
    let processed = dom.element(&tag);
    update_elem_rendition(dom, element, processed);
    process_nested_elements(dom, element, processed, options);
    if is_text_element(dom, Some(processed)) || !dom.iter_tags(processed, &["graphic"]).is_empty() {
        dom.strip_tags(processed, |tag| tag == "quote");
        return Some(processed);
    }
    None
}

pub fn handle_other_elements(
    dom: &mut Dom,
    element: Node,
    potential_tags: &HashSet<String>,
    options: &Options,
) -> Option<Node> {
    if dom.is(element, "div") && dom.get_or_empty(element, "class").contains("w3-code") {
        return Some(handle_code_blocks(dom, element));
    }
    if !dom.is(element, "div") || !potential_tags.contains("div") {
        return None;
    }
    if !dom.is_empty(element) && !text_chars_test(dom.text(element)) {
        return None;
    }
    let processed = handle_textnode(dom, element, options, false, true)?;
    if !text_chars_test(dom.text(processed)) {
        return None;
    }
    dom.clear_attrs(processed);
    dom.set_tag(processed, "p");
    Some(processed)
}

pub fn handle_paragraphs(
    dom: &mut Dom,
    element: Node,
    potential_tags: &HashSet<String>,
    options: &Options,
) -> Option<Node> {
    if dom.is_empty(element) {
        return process_node(dom, element, options);
    }
    let tag = dom.tag(element).to_owned();
    let processed = dom.element(&tag);
    if !options.images {
        let figures: Vec<Node> = dom.descendants(element).into_iter().filter(|sub| dom.is(*sub, "figure")).collect();
        for figure in figures {
            delete_element(dom, figure, true);
        }
    }
    let unexpected: HashSet<String> = dom
        .descendants(element)
        .into_iter()
        .map(|sub| dom.tag(sub).to_owned())
        .filter(|tag| !potential_tags.contains(tag) && tag != "done")
        .collect();
    dom.strip_tags(element, |tag| unexpected.contains(tag));
    let mut iter = LiveIter::with_self(dom, element, &[]);
    while let Some(child) = iter.next(dom) {
        if let Some(processed_child) = handle_textnode(dom, child, options, false, true) {
            if dom.is(processed_child, "p") {
                let parts: Vec<String> = [dom.text(processed), dom.text(processed_child)]
                    .into_iter()
                    .flatten()
                    .filter(|part| !part.is_empty())
                    .map(str::to_owned)
                    .collect();
                dom.set_text(processed, Some(parts.join(" ")));
                mark_done(dom, child);
                continue;
            }
            let child_tag = dom.tag(child).to_owned();
            let mut newsub = dom.element(&child_tag);
            if INLINE_CONSUMING.contains(&dom.tag(processed_child)) {
                if wraps_inline(dom, processed_child) {
                    define_newelem(dom, Some(processed_child), processed, true);
                    mark_done(dom, child);
                    continue;
                }
                for item in dom.children(processed_child).to_vec() {
                    if dom.is(item, "lb") && dom.tail(item).is_some_and(|tail| !tail.is_empty()) {
                        let tail = format!(" {}", dom.tail_or_empty(item).trim_start());
                        dom.set_tail(item, Some(tail));
                    } else if text_chars_test(dom.text(item)) {
                        let text = format!(" {}", dom.text_or_empty(item));
                        dom.set_text(item, Some(text));
                    }
                }
                let inner: HashSet<String> =
                    dom.children(processed_child).iter().map(|item| dom.tag(*item).to_owned()).collect();
                dom.strip_tags(processed_child, |tag| inner.contains(tag));
                copy_attrs(dom, child, newsub);
            }
            let (text, tail) =
                (dom.text(processed_child).map(str::to_owned), dom.tail(processed_child).map(str::to_owned));
            dom.set_text(newsub, text);
            dom.set_tail(newsub, tail);
            if dom.is(processed_child, "graphic")
                && let Some(image) = handle_image(dom, processed_child, Some(options))
            {
                newsub = image;
            }
            dom.append(processed, newsub);
        }
        mark_done(dom, child);
    }
    if let Some(last) = dom.last_child(processed) {
        if dom.is(last, "lb") && dom.tail(last).is_none() {
            delete_element(dom, last, true);
        }
        return Some(processed);
    }
    if text_chars_test(dom.text(processed)) {
        return Some(processed);
    }
    None
}

/// An image element with its source (resolved against the page) and its description.
pub fn handle_image(dom: &mut Dom, element: Node, options: Option<&Options>) -> Option<Node> {
    let mut link = image_src(dom, element)?;
    if !link.starts_with("http") {
        match options.and_then(|options| options.url.as_deref()) {
            Some(url) => link = safe_relative_url(url, &link),
            None => {
                if let Some(rest) = link.strip_prefix("//") {
                    link = format!("http://{rest}");
                }
            }
        }
    }
    let tag = dom.tag(element).to_owned();
    let processed = dom.element(&tag);
    dom.set(processed, "src", &link);
    for attr in ["alt", "title"] {
        if let Some(value) = dom.get(element, attr).filter(|value| !value.is_empty()).map(str::to_owned) {
            dom.set(processed, attr, &value);
        }
    }
    let tail = dom.tail(element).map(str::to_owned);
    dom.set_tail(processed, tail);
    Some(processed)
}

/// Process a text element by what it is.
pub fn handle_textelem(
    dom: &mut Dom,
    element: Node,
    potential_tags: &HashSet<String>,
    options: &Options,
) -> Option<Node> {
    let tag = dom.tag(element).to_owned();
    match tag.as_str() {
        "list" => handle_lists(dom, element, options),
        "code" | "quote" => handle_quotes(dom, element, options),
        "head" => handle_titles(dom, element, options),
        "p" => handle_paragraphs(dom, element, potential_tags, options),
        "lb" => {
            if text_chars_test(dom.tail(element)) {
                let this = process_node(dom, element, options)?;
                let paragraph = dom.element("p");
                let tail = dom.tail(this).map(str::to_owned);
                dom.set_text(paragraph, tail);
                // taken from the source, so that the recovery does not emit it again
                dom.set_tail(element, None);
                Some(paragraph)
            } else {
                None
            }
        }
        _ if INLINE_CONSUMING.contains(&tag.as_str()) => handle_formatting(dom, element, options),
        "table" if potential_tags.contains("table") => handle_table(dom, element, potential_tags, options),
        "graphic" if potential_tags.contains("graphic") => handle_image(dom, element, Some(options)),
        _ => handle_other_elements(dom, element, potential_tags, options),
    }
}

// ---- tables ----

const TABLE_ELEMS: &[&str] = &["td", "th"];
/// The most columns or rows a cell spans.
const MAX_SPAN: usize = 100;

/// A new output cell, a header one when asked.
fn define_cell_type(dom: &mut Dom, is_header: bool) -> Node {
    let cell = dom.element("cell");
    if is_header {
        dom.set(cell, "role", "head");
    }
    cell
}

/// The value of a decimal digit of any script.
fn decimal_value(ch: char) -> Option<u32> {
    use crate::category::{GeneralCategory, get_general_category};
    if get_general_category(ch) != GeneralCategory::DecimalNumber {
        return None;
    }
    // the digits of a script run from 0 to 9 without a gap
    let mut value = 0;
    let mut code = ch as u32;
    while value < 9
        && let Some(previous) = char::from_u32(code - 1)
        && get_general_category(previous) == GeneralCategory::DecimalNumber
    {
        value += 1;
        code -= 1;
    }
    Some(value)
}

/// A cell's colspan or rowspan: 1 unless a decimal number, at most `MAX_SPAN`.
pub fn span(dom: &Dom, cell: Node, attr: &str) -> usize {
    let value = dom.get(cell, attr).unwrap_or("1");
    let digits: Option<Vec<u32>> = value.chars().map(decimal_value).collect();
    match digits {
        Some(digits) if !digits.is_empty() => {
            let number =
                digits.iter().fold(0usize, |number, digit| number.saturating_mul(10).saturating_add(*digit as usize));
            number.min(MAX_SPAN)
        }
        _ => 1,
    }
}

/// Empty cells for the columns a cell of an earlier row still spans, at the row's current place.
fn flush_rowspan_phantoms(dom: &mut Dom, rowspan_map: &mut HashMap<usize, usize>, newrow: Node) {
    loop {
        let column = dom.len(newrow);
        let Some(left) = rowspan_map.get_mut(&column) else { break };
        *left -= 1;
        if *left == 0 {
            rowspan_map.remove(&column);
        }
        let cell = define_cell_type(dom, false);
        dom.append(newrow, cell);
    }
}

/// Close a row: the spanned columns after it, padding to the table's width; kept if not empty.
fn finalize_row(dom: &mut Dom, newtable: Node, newrow: Node, rowspan_map: &mut HashMap<usize, usize>, max_cols: usize) {
    flush_rowspan_phantoms(dom, rowspan_map, newrow);
    while dom.len(newrow) < max_cols {
        let cell = define_cell_type(dom, false);
        dom.append(newrow, cell);
    }
    if dom
        .children(newrow)
        .iter()
        .any(|cell| dom.text(*cell).is_some_and(|text| !text.is_empty()) || !dom.is_empty(*cell))
    {
        dom.append(newtable, newrow);
    }
}

/// A source cell's content in the new cell, its inline and block children rebuilt.
fn fill_cell(
    dom: &mut Dom,
    new_cell: Node,
    cell: Node,
    nested_elems: &HashSet<Node>,
    ptags_with_div: &HashSet<String>,
    options: &Options,
) {
    if dom.is_empty(cell) {
        if let Some(processed) = process_node(dom, cell, options) {
            let (text, tail) = (dom.text(processed).map(str::to_owned), dom.tail(processed).map(str::to_owned));
            dom.set_text(new_cell, text);
            dom.set_tail(new_cell, tail);
        }
        return;
    }
    let (text, tail) = (dom.text(cell).map(str::to_owned), dom.tail(cell).map(str::to_owned));
    dom.set_text(new_cell, text);
    dom.set_tail(new_cell, tail);
    // renamed before the walk, so that formatting wraps orphan spans in paragraphs
    mark_done(dom, cell);
    let mut walk = LiveIter::descendants(dom, cell, &[]);
    while let Some(child) = walk.next(dom) {
        if dom.is(child, "done") {
            continue;
        }
        if nested_elems.contains(&child) {
            // nested tables are left to the main loop, their tail goes to the cell holding them
            if dom.is(child, "table")
                && dom
                    .ancestors(child)
                    .into_iter()
                    .find(|ancestor| dom.is(*ancestor, "table"))
                    .is_some_and(|outer| !nested_elems.contains(&outer))
            {
                append_block(dom, new_cell, None, child);
                dom.set_tail(child, None);
            }
            continue;
        }
        if separates_inline(dom, child) && !text_chars_test(dom.tail(child)) {
            dom.sub_element(new_cell, "lb");
            mark_done(dom, child);
            continue;
        }
        let tag = dom.tag(child).to_owned();
        let processed = if TABLE_ELEMS.contains(&tag.as_str()) {
            // a stray cell from malformed HTML
            dom.set_tag(child, "cell");
            handle_textnode(dom, child, options, false, true)
        } else if INLINE_CONSUMING.contains(&tag.as_str()) {
            // an inline wrapper with children and no text of its own is carried whole
            handle_textnode(dom, child, options, false, true).or_else(|| (!dom.is_empty(child)).then_some(child))
        } else if tag == "list" {
            // lists in cells only in recall mode: noise otherwise
            let processed_list = handle_lists(dom, child, options);
            append_block(dom, new_cell, if options.focus == Focus::Recall { processed_list } else { None }, child);
            continue;
        } else {
            handle_textelem(dom, child, ptags_with_div, options)
        };
        define_newelem(dom, processed, new_cell, true);
        mark_done(dom, child);
    }
}

/// A table as rows of cells: captions first, spanned cells as empty cells, every row as wide as
/// the widest; None for a table with no content.
pub fn handle_table(dom: &mut Dom, table: Node, potential_tags: &HashSet<String>, options: &Options) -> Option<Node> {
    let newtable = dom.element("table");
    let mut ptags_with_div = potential_tags.clone();
    ptags_with_div.insert("div".to_owned());
    dom.strip_tags(table, |tag| matches!(tag, "thead" | "tbody" | "tfoot"));
    // the elements of nested tables: left to the main loop, which handles each table
    let nested_elems: HashSet<Node> = dom
        .descendants(table)
        .into_iter()
        .filter(|elem| dom.is(*elem, "table"))
        .flat_map(|nested| dom.iter(nested))
        .collect();
    // direct children only; orphan cells join the current row but do not count for the width
    let mut rows: Vec<Vec<Node>> = vec![Vec::new()];
    let mut captions: Vec<String> = Vec::new();
    let mut max_cols = 0;
    for elem in dom.children(table).to_vec() {
        let tag = dom.tag(elem).to_owned();
        if tag == "tr" {
            let cells: Vec<Node> =
                dom.children(elem).iter().copied().filter(|cell| TABLE_ELEMS.contains(&dom.tag(*cell))).collect();
            max_cols = max_cols.max(cells.iter().map(|cell| span(dom, *cell, "colspan")).sum());
            rows.push(cells);
        } else if TABLE_ELEMS.contains(&tag.as_str()) {
            rows.last_mut().expect("a row").push(elem);
            continue;
        } else if tag == "caption" {
            captions.push(dom.itertext(elem).join(" ").trim().to_owned());
            // its text is taken: not to be emitted again; images are left to the main loop
            for sub in dom.descendants(elem) {
                if dom.is(sub, "graphic") {
                    dom.set_tail(sub, None);
                } else {
                    mark_done(dom, sub);
                }
            }
        } else if tag == "table" {
            continue;
        }
        mark_done(dom, elem);
    }
    let max_cols = max_cols.min(MAX_SPAN);
    for caption in captions.into_iter().filter(|caption| !caption.is_empty()) {
        let caption_cell = define_cell_type(dom, true);
        dom.set_text(caption_cell, Some(caption));
        let caption_row = dom.element("row");
        dom.append(caption_row, caption_cell);
        finalize_row(dom, newtable, caption_row, &mut HashMap::new(), max_cols);
    }
    let mut header_row_emitted = false;
    // the columns that cells of earlier rows still span, with the rows left
    let mut rowspan_map: HashMap<usize, usize> = HashMap::new();
    for cells in rows {
        let newrow = dom.element("row");
        let mut row_has_th = false;
        for cell in cells {
            let is_header = dom.is(cell, "th") && !header_row_emitted;
            row_has_th = row_has_th || is_header;
            flush_rowspan_phantoms(dom, &mut rowspan_map, newrow);
            let new_cell = define_cell_type(dom, is_header);
            let colspan = span(dom, cell, "colspan");
            let rowspan = span(dom, cell, "rowspan");
            if rowspan > 1 {
                let start = dom.len(newrow);
                for column in start..start + colspan {
                    rowspan_map.insert(column, rowspan - 1);
                }
            }
            fill_cell(dom, new_cell, cell, &nested_elems, &ptags_with_div, options);
            // empty cells stay, so that the columns stay aligned
            dom.append(newrow, new_cell);
            for _ in 1..colspan {
                let padding = define_cell_type(dom, is_header);
                dom.append(newrow, padding);
            }
            mark_done(dom, cell);
        }
        finalize_row(dom, newtable, newrow, &mut rowspan_map, max_cols);
        header_row_emitted = header_row_emitted || row_has_th;
    }
    (!dom.is_empty(newtable)).then_some(newtable)
}

// ---- comments ----

/// The comments of a page: the first comment section found, its blocks in a new body, and their
/// text; the section is removed from the tree.
pub fn extract_comments(dom: &mut Dom, tree: Node, options: &Options) -> (Node, String) {
    let comments_body = dom.element("body");
    // not div: trouble with <div class="comment-author meta">
    let potential_tags: HashSet<String> = TAG_CATALOG.iter().map(|tag| (*tag).to_owned()).collect();
    for expression in COMMENTS_XPATH.iter() {
        let Some(subtree) = expression.select(dom, tree).into_iter().next() else { continue };
        let subtree = prune_unwanted_nodes(dom, subtree, &COMMENTS_DISCARD_XPATH, false, 0, false);
        dom.strip_tags(subtree, |tag| tag == "ref" || tag == "span");
        for elem in COMMENTS_DIV_TEXT_XPATH.select(dom, subtree) {
            dom.set_tag(elem, "p");
        }
        for elem in dom.descendants(subtree) {
            // the descendants of an appended block already belong to the output
            if !potential_tags.contains(dom.tag(elem)) || dom.ancestors(elem).contains(&comments_body) {
                continue;
            }
            let processed = if dom.is(elem, "p") && !dom.is_empty(elem) {
                let processed = handle_paragraphs(dom, elem, &potential_tags, options);
                if let Some(processed) = processed {
                    let tail = dom.tail(elem).map(str::to_owned);
                    dom.set_tail(processed, tail);
                }
                processed
            } else {
                handle_textnode(dom, elem, options, true, false)
            };
            if let Some(processed) = processed {
                dom.clear_attrs(processed);
                dom.append(comments_body, processed);
            }
        }
        if !dom.is_empty(comments_body) {
            delete_element(dom, subtree, false);
            break;
        }
    }
    sanitize_tree(dom, comments_body);
    strip_block_whitespace(dom, comments_body);
    let text = dom.itertext(comments_body).join(" ").trim().to_owned();
    (comments_body, text)
}

static ARTICLE_END_MARK: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(r"(?:^|[\s_-])share|sharethis|social|taboola|outbrain|(?:^|[\s_-])comments?(?:[\s_-]|$)|disqus")
});
const STORY_REGION_SHARE: f64 = 2.0 / 3.0;

fn article_end_marks(dom: &Dom, tree: Node, order: &HashMap<Node, usize>) -> Vec<usize> {
    let mut marks: Vec<usize> = dom
        .iter(tree)
        .into_iter()
        .filter(|elem| {
            ARTICLE_END_MARK.is_match(dom.get_or_empty(*elem, "class"))
                || ARTICLE_END_MARK.is_match(dom.get_or_empty(*elem, "id"))
        })
        .map(|elem| order[&elem])
        .collect();
    marks.sort_unstable();
    marks
}

/// A recovered block: the block, its place in the page, and the ancestors it had there.
type Recovered = (Node, Option<usize>, Vec<Node>);

/// Remove the recovered blocks outside the article's region that come after its end, or before
/// it without being a sentence.
fn drop_trailing_furniture(dom: &mut Dom, recovered: &[Recovered], order: &HashMap<Node, usize>, marks: &[usize]) {
    let total: usize = recovered.iter().map(|(block, _, _)| char_len(&elem_text(dom, *block))).sum();
    if total == 0 {
        return;
    }
    let mut weight: Vec<(Node, usize)> = Vec::new();
    for (block, _, ancestors) in recovered {
        let length = char_len(&elem_text(dom, *block));
        for ancestor in ancestors {
            match weight.iter_mut().find(|(node, _)| node == ancestor) {
                Some((_, chars)) => *chars += length,
                None => weight.push((*ancestor, length)),
            }
        }
    }
    let candidates: Vec<Node> = weight
        .iter()
        .filter(|(_, chars)| *chars as f64 >= STORY_REGION_SHARE * total as f64)
        .map(|(node, _)| *node)
        .collect();
    let mut region: Option<(Node, usize)> = None;
    for candidate in candidates {
        let depth = dom.ancestors(candidate).len();
        if region.is_none_or(|(_, best)| depth > best) {
            region = Some((candidate, depth));
        }
    }
    let Some((region, _)) = region else { return };
    let start_of = |node: Node| order.get(&node).map_or(-1, |at| *at as isize);
    let region_start = start_of(region);
    let region_end = dom.iter(region).into_iter().map(start_of).max().unwrap_or(-1);
    let cut = marks.iter().copied().find(|mark| *mark as isize > region_end);
    for (block, start, ancestors) in recovered {
        if ancestors.contains(&region) {
            continue;
        }
        let start = start.map_or(-1, |at| at as isize);
        if cut.is_some_and(|cut| start > cut as isize)
            || (start < region_start && !is_sentence(&elem_text(dom, *block)))
        {
            dom.remove(*block);
        }
    }
}

const SENTENCE_MIN_WORDS: usize = 15;
static SENTENCE_END: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("[.!?…][\"'’”)]?$"));

fn is_sentence(text: &str) -> bool {
    SENTENCE_END.is_match(text.trim()) || text.split_whitespace().count() >= SENTENCE_MIN_WORDS
}

static WILD_BASE: &str = ".//code|.//p|.//quote|.//table|.//div[contains(@class, 'w3-code')]";
static WILD_RECALL: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(&format!("{WILD_BASE}|.//div|.//lb|.//list")));
static WILD_BALANCED: LazyLock<XPath> = LazyLock::new(|| {
    XPath::compiled(&format!(
        "{WILD_BASE}|.//list[preceding-sibling::*[1][self::p][substring(normalize-space(), string-length(normalize-space()))=':']]"
    ))
});
static WILD_PRECISION: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(WILD_BASE));
/// Marks the copies of the elements the main pass unwrapped.
const UNWRAPPED: &str = "unwrapped";

/// Look for the wild elements left out, in and outside the frame, to recover missing text.
pub fn recover_wild_text(
    dom: &mut Dom,
    tree: Node,
    result_body: Node,
    options: &Options,
    potential_tags: Option<&HashSet<String>>,
    pairs: &[(Node, Node)],
) -> Node {
    recover_wild_text_with_cap(dom, tree, result_body, options, potential_tags, pairs, DEDUPE_SCAN_CAP)
}

/// `recover_wild_text`, the substring check against the text kept so far skipped once that
/// text is longer than `scan_cap` characters.
pub fn recover_wild_text_with_cap(
    dom: &mut Dom,
    tree: Node,
    result_body: Node,
    options: &Options,
    potential_tags: Option<&HashSet<String>>,
    pairs: &[(Node, Node)],
    scan_cap: usize,
) -> Node {
    let mut potential: HashSet<String> = match potential_tags {
        Some(tags) => tags.clone(),
        None => TAG_CATALOG.iter().map(|tag| (*tag).to_owned()).collect(),
    };
    let search: &XPath = match options.focus {
        Focus::Recall => {
            potential.insert("div".to_owned());
            potential.insert("lb".to_owned());
            &WILD_RECALL
        }
        Focus::Balanced => &WILD_BALANCED,
        Focus::Precision => &WILD_PRECISION,
    };
    let no_frame = dom.is_empty(result_body);
    let order: HashMap<Node, usize> = if no_frame {
        dom.iter(tree).into_iter().enumerate().map(|(index, node)| (node, index)).collect()
    } else {
        HashMap::new()
    };
    let marks = if no_frame { article_end_marks(dom, tree, &order) } else { Vec::new() };
    let mut recovered: Vec<Recovered> = Vec::new();
    // the main pass's pruning unwraps spans and links, leaving their text, children and tail to their
    // neighbours: unwrap the copies the same way, so the texts compared below sit where the main pass
    // put them. A pruned element keeps its text and tail, an unwrapped one keeps nothing
    let filled = |dom: &Dom, node: Node| {
        !dom.is_empty(node)
            || dom.text(node).is_some_and(|text| !text.is_empty())
            || dom.tail(node).is_some_and(|tail| !tail.is_empty())
    };
    for &(source, twin) in pairs {
        if dom.parent(source).is_none() && !filled(dom, source) && dom.parent(twin).is_some() && filled(dom, twin) {
            dom.set_tag(twin, UNWRAPPED);
        }
    }
    dom.strip_tags(tree, |tag| tag == UNWRAPPED);
    // an element moved into the output and deleted there again, like a trailing title, is out of it
    let in_output: Vec<bool> = pairs.iter().map(|&(source, _)| dom.root(source) == result_body).collect();
    // texts and tails the main pass took after copying them, before the pruning merges tails into them
    for (&(source, twin), &moved) in pairs.iter().zip(&in_output) {
        if dom.text(twin).is_some_and(|text| !text.is_empty()) && dom.text(source).is_none_or(str::is_empty) {
            dom.set_text(twin, None);
        }
        if dom.tail(twin).is_some_and(|tail| !tail.is_empty())
            && (moved || (dom.is(source, "done") && dom.tail(source).is_none()))
        {
            dom.set_tail(twin, None);
        }
    }
    let parents: HashSet<Node> = pairs
        .iter()
        .map(|(_, twin)| *twin)
        .filter(|twin| !dom.is_empty(*twin) && dom.parent(*twin).is_some())
        .collect();
    let search_tree = prune_unwanted_sections(dom, tree, &potential, options, options.fast, 0);
    // the sources marked done or moved into the output, and the containers left empty, removed
    // bottom-up so that nested containers empty out in turn
    for (&(source, twin), &moved) in pairs.iter().zip(&in_output).rev() {
        let emptied = parents.contains(&twin) && dom.is_empty(twin) && dom.text(twin).is_none_or(str::is_empty);
        if dom.is(source, "done") || moved || emptied {
            // emitted tails were cleared above, the removed block separated the texts around it
            if let Some(tail) = dom.tail(twin).filter(|tail| tail.chars().next().is_some_and(|ch| !py_isspace(ch))) {
                let spaced = format!(" {tail}");
                dom.set_tail(twin, Some(spaced));
            }
            delete_element(dom, twin, true);
        }
    }
    let subelems = search.select(dom, search_tree);
    let elem_texts: Vec<String> = dom.children(result_body).iter().map(|el| elem_text(dom, *el)).collect();
    let mut existing: String =
        elem_texts.iter().filter(|text| !text.is_empty()).cloned().collect::<Vec<_>>().join("\n");
    let mut existing_elems: HashSet<String> = elem_texts.into_iter().collect();
    let mut handled: HashSet<Node> = HashSet::new();
    for subelem in subelems {
        if dom.ancestors(subelem).iter().any(|ancestor| handled.contains(ancestor)) {
            continue;
        }
        if in_page_chrome(dom, subelem) {
            continue;
        }
        let source: (Option<usize>, Vec<Node>) =
            if no_frame { (order.get(&subelem).copied(), dom.ancestors(subelem)) } else { (None, Vec::new()) };
        let Some(processed) = handle_textelem(dom, subelem, &potential, options) else { continue };
        if processed == subelem {
            handled.insert(subelem);
        }
        let text = elem_text(dom, processed);
        let images: HashSet<String> = dom
            .iter_tags(processed, &["graphic"])
            .into_iter()
            .map(|img| dom.get_or_empty(img, "src").to_owned())
            .collect();
        if text.is_empty() && !images.is_empty() {
            let present: HashSet<String> = dom
                .iter_tags(result_body, &["graphic"])
                .into_iter()
                .map(|img| dom.get_or_empty(img, "src").to_owned())
                .collect();
            if images.is_subset(&present) {
                continue;
            }
        }
        let under_cap = char_len(&existing) <= scan_cap;
        let fragment = if text_chars_test(dom.tail(processed)) {
            trim(&format!("{text}{}", dom.tail_or_empty(processed)))
        } else {
            String::new()
        };
        if !text.is_empty()
            && (existing_elems.contains(&text)
                || (under_cap
                    && ((char_len(&text) > MIN_DUPLICATE_LENGTH && existing.contains(&text))
                        || (!fragment.is_empty() && existing.contains(&fragment)))))
        {
            continue;
        }
        if options.focus == Focus::Balanced && dom.is(processed, "list") {
            dom.set(processed, DEFERRED_ATTR, "1");
        }
        dom.append(result_body, processed);
        if no_frame {
            recovered.push((processed, source.0, source.1));
        }
        if under_cap {
            existing.push('\n');
            existing.push_str(if fragment.is_empty() { &text } else { &fragment });
        }
        existing_elems.insert(text);
    }
    if no_frame {
        drop_trailing_furniture(dom, &recovered, &order, &marks);
    }
    result_body
}

/// Rule-based deletion of the sections that are not the story.
pub fn prune_unwanted_sections(
    dom: &mut Dom,
    tree: Node,
    potential_tags: &HashSet<String>,
    options: &Options,
    keep_teasers: bool,
    extracted_len: usize,
) -> Node {
    let precision = options.focus == Focus::Precision;
    let tree = prune_unwanted_nodes(dom, tree, &OVERALL_DISCARD_XPATH, true, extracted_len, true);
    if !potential_tags.contains("graphic") {
        prune_unwanted_nodes(dom, tree, &DISCARD_IMAGE_ELEMENTS, false, 0, false);
    }
    if options.focus != Focus::Recall {
        if !keep_teasers {
            prune_unwanted_nodes(dom, tree, &TEASER_DISCARD_XPATH, false, 0, false);
        }
        if precision {
            prune_unwanted_nodes(dom, tree, &PRECISION_DISCARD_XPATH, false, 0, false);
        }
    }
    for _ in 0..2 {
        delete_by_link_density(dom, tree, "div", true, precision);
        delete_by_link_density(dom, tree, "list", false, precision);
        delete_by_link_density(dom, tree, "p", false, precision);
    }
    if potential_tags.contains("table") || precision {
        let tables: Vec<Node> =
            dom.iter_tags(tree, &["table"]).into_iter().filter(|table| link_density_test_tables(dom, *table)).collect();
        for table in tables {
            delete_element(dom, table, false);
        }
    }
    if precision {
        while let Some(last) = dom.last_child(tree).filter(|last| dom.is(*last, "head")) {
            delete_element(dom, last, false);
        }
        delete_by_link_density(dom, tree, "head", false, true);
        delete_by_link_density(dom, tree, "quote", false, true);
    }
    prune_related_lists(dom, tree);
    prune_trailing_calls(dom, tree, options.url.as_deref(), options.min_extracted_size);
    let keep_refs = potential_tags.contains("ref");
    dom.strip_tags(tree, |tag| tag == "span" || (!keep_refs && tag == "ref"));
    tree
}

/// Whether the page's paragraphs (outside other paragraphs) hold `minimum` characters. The whole
/// page counts, also for a frame the pruning deleted.
pub fn has_enough_paragraph_text(dom: &Dom, page: Node, minimum: usize) -> bool {
    let mut length = 0;
    for paragraph in dom.iter_tags(page, &["p"]) {
        if !dom.has_ancestor(paragraph, |tag| tag == "p") {
            for text in dom.itertext(paragraph) {
                length += char_len(text);
                if length >= minimum {
                    return true;
                }
            }
        }
    }
    false
}

static SPLIT_BODY_CLASS: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(r"^(?:article(?:-|__)?body|articleBody|article__content|(?:entry|article)-content)$")
});

/// Append the later containers that continue the same article body (same body class).
fn merge_split_body(dom: &mut Dom, subtree: Node) -> Node {
    let tokens: HashSet<String> = dom
        .get_or_empty(subtree, "class")
        .split_whitespace()
        .filter(|token| SPLIT_BODY_CLASS.is_match(token))
        .map(str::to_owned)
        .collect();
    if tokens.is_empty() {
        return subtree;
    }
    let Some(scope) = dom.ancestors(subtree).into_iter().find(|node| matches!(dom.tag(*node), "article" | "main"))
    else {
        return subtree;
    };
    let tag = dom.tag(subtree).to_owned();
    let mut after = false;
    for other in dom.iter_tags(scope, &[tag.as_str()]) {
        if other == subtree {
            after = true;
            continue;
        }
        if !after || dom.ancestors(other).contains(&subtree) {
            continue;
        }
        if dom.get_or_empty(other, "class").split_whitespace().any(|token| tokens.contains(token)) {
            for child in dom.children(other).to_vec() {
                dom.append(subtree, child);
            }
        }
    }
    subtree
}

const PAGE_CHROME_ROLES: &[&str] = &["banner", "navigation", "contentinfo", "dialog", "alertdialog"];
const SECTIONING: &[&str] = &["article", "aside", "main", "nav", "section"];
static HOLDS_PAGE: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(".//article|.//main|.//h1|.//head[@rend='h1']"));

/// Whether an element sits inside the page's banner, navigation or footer.
pub fn in_page_chrome(dom: &Dom, element: Node) -> bool {
    dom.ancestors(element).into_iter().any(|ancestor| {
        let role = dom.get_or_empty(ancestor, "role").to_lowercase();
        let chrome = dom.is(ancestor, "nav")
            || PAGE_CHROME_ROLES.contains(&role.as_str())
            || (matches!(dom.tag(ancestor), "header" | "footer")
                && !dom.has_ancestor(ancestor, |tag| SECTIONING.contains(&tag)));
        chrome && HOLDS_PAGE.select(dom, ancestor).is_empty()
    })
}

/// The main text of a cleaned page: the first body frame that yields content, its body, text and
/// the tags it kept.
pub fn extract(dom: &mut Dom, tree: Node, options: &Options) -> (Node, String, HashSet<String>) {
    let mut potential: HashSet<String> = TAG_CATALOG.iter().map(|tag| (*tag).to_owned()).collect();
    if options.tables {
        potential.extend(["table", "td", "th", "tr"].map(str::to_owned));
    }
    if options.images {
        potential.insert("graphic".to_owned());
    }
    if options.links {
        potential.insert("ref".to_owned());
    }
    let result_body = dom.element("body");
    let link_texts = page_link_texts(dom, tree, options.url.as_deref());
    for expression in BODY_XPATH.iter() {
        let found = expression.select(dom, tree).into_iter().find(|candidate| !in_page_chrome(dom, *candidate));
        let Some(subtree) = found else { continue };
        let subtree = merge_split_body(dom, subtree);
        let taken = char_len(&trim(&dom.itertext(result_body).join(" ")));
        let extracted_len = if taken >= ESCALATION_MAX_LENGTH { taken } else { 0 };
        let subtree = prune_unwanted_sections(dom, subtree, &potential, options, false, extracted_len);
        if dom.is_empty(subtree) {
            continue;
        }
        let factor = if options.focus == Focus::Precision { 1 } else { 3 };
        if !has_enough_paragraph_text(dom, tree, options.min_extracted_size * factor) {
            potential.insert("div".to_owned());
        }
        let mut subelems = dom.descendants(subtree);
        let tags: HashSet<&str> = subelems.iter().map(|elem| dom.tag(*elem)).collect();
        let only_lb = tags.len() == 1 && tags.contains("lb");
        let inline_only = dom.is(subtree, "div")
            && potential.contains("div")
            && tags.iter().all(|tag| INLINE_FORMATTABLE.contains(tag) || *tag == "lb");
        if only_lb || inline_only {
            subelems = vec![subtree];
        }
        let start = dom.len(result_body);
        let mut lead = None;
        if subelems != [subtree] && text_chars_test(dom.text(subtree)) {
            let paragraph = dom.element("p");
            let text = dom.text(subtree).map(str::to_owned);
            dom.set_text(paragraph, text);
            lead = process_node(dom, paragraph, options);
        }
        for elem in subelems {
            if dom.root(elem) == result_body {
                continue;
            }
            let tag = dom.tag(elem).to_owned();
            let tail = dom.tail(elem).map(str::to_owned);
            let processed = handle_textelem(dom, elem, &potential, options);
            if let Some(processed) = processed {
                dom.append(result_body, processed);
                if dom.root(elem) != result_body {
                    mark_done(dom, elem);
                }
            }
            if REBUILT_BLOCKS.contains(&tag.as_str())
                && text_chars_test(tail.as_deref())
                && processed.is_none_or(|processed| dom.tail(processed).is_none())
            {
                let paragraph = dom.element("p");
                dom.set_text(paragraph, tail);
                if process_node(dom, paragraph, options).is_some() {
                    dom.append(result_body, paragraph);
                    dom.set_tail(elem, None);
                }
            } else if let Some(processed) = processed
                && dom.tail(processed).is_some()
                && dom.root(elem) != result_body
            {
                // a tail carried by a copy is taken from the source too
                dom.set_tail(elem, None);
            }
        }
        while let Some(last) = dom.last_child(result_body).filter(|last| NOT_AT_THE_END.contains(&dom.tag(*last))) {
            delete_element(dom, last, false);
        }
        // a frame that gave only a list of links to other pages is no article: drop it, search on
        let added: Vec<Node> = dom.children(result_body).get(start..).unwrap_or_default().to_vec();
        let texts: Vec<String> = added.iter().map(|elem| elem_text(dom, *elem)).collect();
        if !added.is_empty() && link_text_share(&texts, &link_texts) >= LINK_LIST_FRAME_SHARE {
            for elem in added {
                dom.remove(elem);
            }
            continue;
        }
        if dom.children(result_body).iter().filter(|elem| !dom.is(**elem, "graphic")).count() > 1 {
            if let Some(lead) = lead {
                dom.insert(result_body, start, lead);
                dom.set_text(subtree, None);
            }
            break;
        }
    }
    let text = dom.itertext(result_body).join(" ").trim().to_owned();
    (result_body, text, potential)
}

/// The page's main content: the frame found by the body expressions, its elements converted and
/// probed, and the wild text recovered when that gives too little.
pub fn extract_content(dom: &mut Dom, cleaned_tree: Node, options: &Options) -> (Node, String) {
    let backup = dom.deep_copy(cleaned_tree);
    let order = dom.iter(cleaned_tree);
    let (mut result_body, mut text, potential) = extract(dom, cleaned_tree, options);
    if dom.is_empty(result_body) || char_len(&text) < options.min_extracted_size {
        let pairs: Vec<(Node, Node)> = order.iter().copied().zip(dom.iter(backup)).collect();
        result_body = recover_wild_text(dom, backup, result_body, options, Some(&potential), &pairs);
        text = dom.itertext(result_body).join(" ").trim().to_owned();
        let deferred: Vec<Node> = dom
            .children(result_body)
            .iter()
            .copied()
            .filter(|el| dom.is(*el, "list") && dom.has(*el, DEFERRED_ATTR))
            .collect();
        if !deferred.is_empty() {
            let gated = dom.deep_copy(result_body);
            for elem in dom.children(gated).to_vec() {
                if dom.is(elem, "list") && dom.has(elem, DEFERRED_ATTR) {
                    delete_element(dom, elem, false);
                }
            }
            let gated_text = dom.itertext(gated).join(" ").trim().to_owned();
            if char_len(&gated_text) >= options.min_extracted_size {
                text = gated_text;
            } else {
                for elem in deferred {
                    dom.remove_attr(elem, DEFERRED_ATTR);
                }
            }
        }
    }
    let mut previous: Option<String> = None;
    for el in dom.children(result_body).to_vec() {
        let current = elem_text(dom, el);
        if !current.is_empty()
            && previous.as_deref() == Some(current.as_str())
            && char_len(&current) > MIN_DUPLICATE_LENGTH
        {
            delete_element(dom, el, false);
        } else {
            previous = Some(current);
        }
    }
    dom.strip_elements(result_body, |tag| tag == "done", true);
    dom.strip_tags(result_body, |tag| tag == "div");
    for linebreak in dom.iter_tags(result_body, &["lb"]) {
        if dom.tail(linebreak).is_some_and(|tail| !tail.is_empty())
            && !text_chars_test(dom.tail(linebreak))
            && !dom.has_ancestor(linebreak, |tag| SPACING_PROTECTED.contains(&tag))
        {
            dom.set_tail(linebreak, None);
        }
    }
    (result_body, text)
}

/// The lists recovered after a colon, deferred from the lengths that gate the rescues.
pub fn deferred_lists(dom: &Dom, body: Node) -> Vec<Node> {
    dom.children(body).iter().copied().filter(|el| dom.is(*el, "list") && dom.has(*el, DEFERRED_ATTR)).collect()
}

#[cfg(test)]
mod tests;
