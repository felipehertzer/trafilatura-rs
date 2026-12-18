//! Cleaning the page before extraction, pruning what is not the story, link density, and the
//! conversion of HTML tags to the extraction's own (`p`, `head`, `list`, `item`, `ref`, `lb`...).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::deduplication::duplicate_test;
use crate::pattern::Pattern;
use crate::settings::{CUT_EMPTY_ELEMS, Focus, Options};
use crate::tree::{Dom, Node};
use crate::urls::join;
use crate::utils::{
    RE_FILTER, RELATED_LABEL, casefold, char_len, image_src, py_isspace, safe_relative_url, textfilter, trim,
};
use crate::xmlout::{delete_element, separates_inline};
use crate::xpath::XPath;
use crate::xpaths::{CHROME_CLASS, CHROME_ID};

/// The formatting tags and what they become as `hi`.
const REND_TAGS: &[(&str, &str)] = &[
    ("em", "#i"),
    ("i", "#i"),
    ("b", "#b"),
    ("strong", "#b"),
    ("u", "#u"),
    ("kbd", "#t"),
    ("samp", "#t"),
    ("tt", "#t"),
    ("var", "#t"),
    ("sub", "#sub"),
    ("sup", "#sup"),
];

const PRESERVE_IMG_CLEANING: &[&str] = &["figure", "picture", "source"];
const CODE_INDICATORS: &[&str] = &["{", "(\"", "('", "\n    "];

static TEX_ANNOTATION: LazyLock<XPath> =
    LazyLock::new(|| XPath::compiled(".//*[local-name()=\"annotation\"][@encoding=\"application/x-tex\"]"));

fn text_len(dom: &Dom, node: Node) -> usize {
    char_len(&dom.text_content(node))
}

fn trimmed_len(dom: &Dom, node: Node) -> usize {
    char_len(&trim(&dom.text_content(node)))
}

/// Turn MathML into its LaTeX source, kept in the tail, so formulas survive the cleaning of `<math>`.
pub fn recover_math(dom: &mut Dom, tree: Node) {
    for element in dom.iter_tags(tree, &["math"]) {
        let annotation = TEX_ANNOTATION.select(dom, element);
        let latex = match annotation.first() {
            Some(found) => trim(dom.text_or_empty(*found)),
            None => trim(dom.get_or_empty(element, "alttext")),
        };
        if latex.is_empty() {
            continue;
        }
        let (opening, closing) =
            if dom.get(element, "display") == Some("block") { ("\\[", "\\]") } else { ("\\(", "\\)") };
        let tail = format!("{opening}{latex}{closing}{}", dom.tail_or_empty(element));
        dom.set_tail(element, Some(tail));
    }
}

const WIDGET_MAX_CHARS: usize = 600;
const WIDGET_LINE_MAX_CHARS: usize = 100;
static ACCOUNT_FORM: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled_i(r"regist|log-?in|sign-?(?:in|up)|subscri|news-?letter"));
static OTHER_FORM: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i("comment|reply|search"));
static ACCOUNT_INPUT: LazyLock<XPath> =
    LazyLock::new(|| XPath::compiled(".//input[@type='email' or @type='password']"));

/// A form that signs the reader up, in or on: named so, or asking for an email or a password.
fn account_form(dom: &Dom, form: Node) -> bool {
    let names = ["id", "class", "action", "name"].map(|attr| dom.get_or_empty(form, attr)).join(" ");
    if OTHER_FORM.is_match(&names) {
        return false;
    }
    ACCOUNT_FORM.is_match(&names) || !ACCOUNT_INPUT.select(dom, form).is_empty()
}

/// The largest block around a sign-up form that holds nothing but its short texts.
fn form_widget(dom: &Dom, form: Node, total: usize) -> Node {
    let mut widget = form;
    if !account_form(dom, form) {
        return widget;
    }
    for parent in dom.ancestors(form) {
        let length = trimmed_len(dom, parent);
        if !matches!(dom.tag(parent), "div" | "section" | "aside")
            || length > WIDGET_MAX_CHARS
            || length * 3 > total
            || !dom
                .iter_tags(parent, &["h1"])
                .into_iter()
                .filter(|found| *found != parent)
                .collect::<Vec<_>>()
                .is_empty()
            || dom.iter_tags(parent, &["p", "li"]).into_iter().any(|p| trimmed_len(dom, p) > WIDGET_LINE_MAX_CHARS)
        {
            break;
        }
        widget = parent;
    }
    widget
}

/// Delete the forms, keeping one that wraps the page's main content (ASP.NET puts the whole page
/// in one form) as a plain container.
fn handle_forms(dom: &mut Dom, tree: Node) {
    let forms = dom.iter_tags(tree, &["form"]);
    if forms.is_empty() {
        return;
    }
    let total = text_len(dom, tree);
    for form in forms {
        if total > 0 && text_len(dom, form) * 2 > total {
            dom.set_tag(form, "div");
        } else {
            let widget = form_widget(dom, form, total);
            delete_element(dom, widget, true);
        }
    }
}

const ALTERNATE_CONTENT: &[&str] = &["noscript", "fencedframe"];
/// Non-content elements (scripts, styles, head, noscript) never hold swallowed article prose.
const ALWAYS_CLEANED: &[&str] = &["head", "noscript", "script", "style"];
const UNDO_MAX_WORDS: usize = 50;

/// A short status notice standing in for the text: no link, no button, no paragraph of prose. A
/// script moving a streamed part into place counts too (Yahoo: `$RC("B:1","S:1")` before
/// `<div hidden id="S:2">`), but only prose then shows the hidden part is the story.
const STATUS_NOTICE: &str = "not(self::button) and not(.//a) and not(.//button) and string-length(normalize-space()) > 0 \
     and string-length(normalize-space()) < 100 and not(.//p[string-length(normalize-space()) > 80])";
const VISIBLE_TEXT: &str = ".//text()[normalize-space()][not(ancestor::script or ancestor::style)]";

/// The rest of an article that a "continue reading" control reveals, hidden right after it. Behind a
/// notice of visible text the story may be told in short paragraphs, one sentence each, as long as one
/// of them is a full one (McPherson's police and court news).
static HIDDEN_CONTINUATION: LazyLock<XPath> = LazyLock::new(|| {
    XPath::compiled(&format!(
        ".//*[@hidden or @style][@hidden or contains(translate(@style, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ \t\r\n', 'abcdefghijklmnopqrstuvwxyz'),\
         'display:none')]\
         [(count(.//p[string-length(normalize-space()) > 80]) >= 2 \
         and ((preceding-sibling::*[1][self::button or (.//button and normalize-space() = normalize-space(.//button[1]))]\
         and preceding-sibling::*[descendant-or-self::p[string-length(normalize-space()) > 80]])\
         or (preceding-sibling::*[1][{STATUS_NOTICE}]\
         and preceding-sibling::*[position() > 1][descendant-or-self::p[normalize-space()]])))\
         or (.//p[string-length(normalize-space()) > 80] and count(.//p[normalize-space()]) >= 2 \
         and preceding-sibling::*[1][{STATUS_NOTICE} and not(self::script or self::style) and {VISIBLE_TEXT}]\
         and preceding-sibling::*[position() > 1][descendant-or-self::p[normalize-space()]])]",
    ))
});
static STAND_IN_NOTICE: LazyLock<XPath> = LazyLock::new(|| {
    XPath::compiled(
        "self::*[not(self::button) and not(.//a) and not(.//button) and string-length(normalize-space()) < 100 \
         and not(.//p[string-length(normalize-space()) > 80])]",
    )
});
static NESTED_CONTINUATION: LazyLock<XPath> = LazyLock::new(|| {
    XPath::compiled(
        ".//*[@hidden or contains(translate(@style, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ \t\r\n', 'abcdefghijklmnopqrstuvwxyz'),\
         'display:none')][.//p]",
    )
});

/// No content: what may follow the last block of an article in its container.
const NO_CONTENT: &[&str] = &["style", "script", "noscript", "template", "link", "meta"];

/// Only scripts, style sheets or page chrome (a sidebar the markup put there) follow it.
fn ends_its_container(dom: &Dom, elem: Node) -> bool {
    dom.following_siblings(elem).into_iter().all(|sibling| {
        NO_CONTENT.contains(&dom.tag(sibling))
            || CHROME_CLASS.is_match(dom.get_or_empty(sibling, "class"))
            || CHROME_ID.is_match(dom.get_or_empty(sibling, "id"))
    })
}

/// Un-hide the rest of an article kept behind a continue-reading control; the notice standing in
/// for the text until a script loads it goes. The hidden block is the last in its container, a
/// style sheet, a script or page chrome aside.
pub fn reveal_hidden_continuation(dom: &mut Dom, tree: Node) {
    let mut revealed: HashSet<Node> = HashSet::new();
    let found: Vec<Node> =
        HIDDEN_CONTINUATION.select(dom, tree).into_iter().filter(|elem| ends_its_container(dom, *elem)).collect();
    for elem in found {
        let mut parts = vec![elem];
        // its own last block hidden again is the rest of the same story (McPherson's #lockable-2, which
        // div#pianoArticleContentFooter may follow)
        parts.extend(NESTED_CONTINUATION.select(dom, elem).into_iter().filter(|part| ends_its_container(dom, *part)));
        for part in parts {
            if revealed.contains(&part) {
                continue;
            }
            let in_story = dom.ancestors(part).iter().any(|ancestor| revealed.contains(ancestor));
            revealed.insert(part);
            dom.remove_attr(part, "hidden");
            dom.remove_attr(part, "style");
            if let Some(notice) = dom.previous(part)
                && !in_story
                && !STAND_IN_NOTICE.select(dom, notice).is_empty()
            {
                delete_element(dom, notice, false);
            }
        }
    }
}

const FIGURE_PROSE_MIN_CHARS: usize = 80;
const FIGURE_PROSE_EXCLUDED: &[&str] = &["figcaption", "blockquote", "table", "figure"];

/// The paragraphs of a figure that are its own text, not a caption, quote, table or nested figure.
fn figure_paragraphs(dom: &Dom, figure: Node) -> Vec<Node> {
    dom.iter_tags(figure, &["p"])
        .into_iter()
        .filter(|para| {
            let mut between = Vec::new();
            for ancestor in dom.ancestors(*para) {
                if ancestor == figure {
                    break;
                }
                between.push(dom.tag(ancestor));
            }
            !between.iter().any(|tag| FIGURE_PROSE_EXCLUDED.contains(tag)) && !trim(&dom.text_content(*para)).is_empty()
        })
        .collect()
}

/// Move the prose paragraphs of a figure out of it, in place, before the figure is discarded.
fn keep_figure_prose(dom: &mut Dom, tree: Node) {
    for figure in dom.iter_tags(tree, &["figure"]) {
        let Some(parent) = dom.parent(figure) else { continue };
        let paragraphs = figure_paragraphs(dom, figure);
        if !paragraphs.iter().any(|p| trimmed_len(dom, *p) >= FIGURE_PROSE_MIN_CHARS) {
            continue;
        }
        let index = dom.index(figure).expect("a child");
        for (offset, para) in paragraphs.into_iter().enumerate() {
            dom.set_tail(para, None);
            dom.insert(parent, index + offset, para);
        }
    }
}

/// Prune the tree of what is not content; `tree` is replaced when the cleaning would leave
/// almost no text.
pub fn tree_cleaning(dom: &mut Dom, tree: Node, options: &Options) -> Node {
    reveal_hidden_continuation(dom, tree);
    recover_math(dom, tree);
    let mut cleaning: HashSet<&str> = options.cleaned_tags.iter().map(String::as_str).collect();
    let mut stripping: HashSet<&str> = options.stripped_tags.iter().map(String::as_str).collect();
    let clean_forms = cleaning.remove("form");
    if !options.tables {
        cleaning.extend(["table", "td", "th", "tr"]);
    } else {
        for elem in dom.iter_tags(tree, &["figure", "table"]) {
            let layout = if dom.is(elem, "figure") {
                dom.descendants(elem).into_iter().any(|sub| dom.is(sub, "table"))
            } else {
                matches!(dom.get(elem, "role"), Some("presentation" | "none"))
            };
            if layout {
                dom.set_tag(elem, "div");
            }
        }
        for tfoot in dom.iter_tags(tree, &["tfoot"]) {
            if let Some(parent) = dom.parent(tfoot)
                && dom.is(parent, "table")
            {
                dom.append(parent, tfoot);
            }
        }
        for thead in dom.iter_tags(tree, &["thead"]) {
            for row in dom.children(thead).to_vec() {
                if dom.is(row, "tr") {
                    for cell in dom.children(row).to_vec() {
                        if dom.is(cell, "td") {
                            dom.set_tag(cell, "th");
                        }
                    }
                }
            }
        }
    }
    if cleaning.contains("figure") && !options.images {
        keep_figure_prose(dom, tree);
    }
    if options.images {
        for tag in PRESERVE_IMG_CLEANING {
            cleaning.remove(tag);
        }
        stripping.remove("img");
        if cleaning.contains("noscript") {
            let mut seen: HashMap<Option<Node>, HashSet<Option<String>>> = HashMap::new();
            for noscript in dom.iter_tags(tree, &["noscript"]) {
                let parent = dom.parent(noscript);
                seen.entry(parent).or_insert_with(|| match parent {
                    Some(parent) => dom
                        .iter_tags(parent, &["img"])
                        .into_iter()
                        .filter(|img| !dom.has_ancestor(*img, |tag| tag == "noscript"))
                        .map(|img| image_src(dom, img))
                        .collect(),
                    None => HashSet::new(),
                });
                for img in dom.iter_tags(noscript, &["img"]) {
                    let source = image_src(dom, img);
                    let present = seen.get_mut(&parent).expect("collected");
                    if source.is_some() && !present.contains(&source) && dom.get(img, "width") != Some("1") {
                        dom.set_tail(img, None);
                        dom.add_previous(noscript, img);
                        present.insert(source);
                    }
                }
            }
        }
    }
    for template in dom.iter_tags(tree, &["template"]) {
        if dom.get(template, "shadowrootmode").or_else(|| dom.get(template, "shadowroot")).is_none() {
            delete_element(dom, template, true);
        }
    }
    dom.strip_tags(tree, |tag| stripping.contains(tag));

    // non-content elements go before the backup below, so that an undo cannot restore scripts or styles
    let non_content: Vec<&str> = ALWAYS_CLEANED.iter().copied().filter(|tag| cleaning.contains(tag)).collect();
    if !non_content.is_empty() {
        dom.strip_elements(tree, |tag| non_content.contains(&tag), false);
        cleaning.retain(|tag| !non_content.contains(tag));
    }

    // Undo the deletions if they remove every paragraph and leave almost no text (a page swallowed
    // by an unclosed <aside> or <button>).
    let paragraphs: Vec<Node> = dom
        .iter_tags(tree, &["p"])
        .into_iter()
        .filter(|p| !dom.has_ancestor(*p, |tag| ALTERNATE_CONTENT.contains(&tag)))
        .collect();
    // a paragraph survives unless paragraphs are cleaned themselves or a cleaned element holds it
    let survives = |p: &Node| !cleaning.contains("p") && !dom.has_ancestor(*p, |tag| cleaning.contains(tag));
    let backup =
        if !paragraphs.is_empty() && !paragraphs.iter().any(survives) { Some(dom.deep_copy(tree)) } else { None };
    dom.strip_elements(tree, |tag| cleaning.contains(tag), false);
    let mut tree = tree;
    if let Some(backup) = backup {
        let words: usize = dom.itertext(tree).join(" ").split_whitespace().count();
        if options.focus == Focus::Recall || words < UNDO_MAX_WORDS {
            tree = backup;
            if !options.tables && options.focus != Focus::Recall {
                dom.strip_tags(tree, |tag| matches!(tag, "table" | "tr" | "td" | "th"));
            }
        }
    }
    // Prefixed tags (Word's <o:p>, <fb:like>) keep their text.
    dom.strip_tags(tree, |tag| tag.contains(':'));
    if clean_forms {
        handle_forms(dom, tree);
    }
    prune_html(dom, tree, options.focus)
}

/// Delete the empty elements among the ones that do not matter empty.
pub fn prune_html(dom: &mut Dom, tree: Node, focus: Focus) -> Node {
    let tails = focus != Focus::Precision;
    let empty: Vec<Node> = dom
        .descendants(tree)
        .into_iter()
        .filter(|elem| CUT_EMPTY_ELEMS.contains(&dom.tag(*elem)) && dom.text(*elem).is_none() && dom.is_empty(*elem))
        .collect();
    for element in empty {
        delete_element(dom, element, tails);
    }
    tree
}

/// The elements the expressions select, each once, in the order found.
fn matches_of(dom: &Dom, tree: Node, nodelist: &[XPath]) -> Vec<Node> {
    let mut seen = HashSet::new();
    nodelist.iter().flat_map(|expression| expression.select(dom, tree)).filter(|elem| seen.insert(*elem)).collect()
}

/// Prune what the expressions select. With a backup, nothing goes when that would remove almost
/// all the text; text already extracted by a narrower frame (`extracted_len`) counts as kept. With
/// `beside_content`, the clear page chrome beside the frame's text still goes then.
pub fn prune_unwanted_nodes(
    dom: &mut Dom,
    tree: Node,
    nodelist: &[XPath],
    with_backup: bool,
    extracted_len: usize,
    beside_content: bool,
) -> Node {
    if !with_backup {
        for expression in nodelist {
            for subtree in expression.select(dom, tree) {
                delete_element(dom, subtree, true);
            }
        }
        return tree;
    }
    let matches = matches_of(dom, tree, nodelist);
    let set: HashSet<Node> = matches.iter().copied().collect();
    let outer: Vec<Node> =
        matches.iter().copied().filter(|elem| !dom.ancestors(*elem).iter().any(|a| set.contains(a))).collect();
    let old_len = text_len(dom, tree) + extracted_len;
    let removed: usize = outer.iter().map(|elem| text_len(dom, *elem)).sum();
    if (old_len as f64 - removed as f64) > old_len as f64 / 7.0 {
        for elem in outer {
            delete_element(dom, elem, true);
        }
    } else if beside_content {
        prune_beside_content(dom, tree, &matches, old_len);
    }
    tree
}

const MAIN_BLOCK_MIN_TEXT: usize = 500;

/// The element whose own paragraphs hold the most text: the frame's article body.
fn main_text_block(dom: &Dom, tree: Node) -> Option<Node> {
    let mut weight: Vec<(Node, usize)> = Vec::new();
    for para in dom.iter_tags(tree, &["p"]) {
        if let Some(parent) = dom.parent(para) {
            let length = trimmed_len(dom, para);
            match weight.iter_mut().find(|(node, _)| *node == parent) {
                Some((_, total)) => *total += length,
                None => weight.push((parent, length)),
            }
        }
    }
    // The first of the heaviest, as max() over a dict in insertion order.
    let mut best: Option<(Node, usize)> = None;
    for (node, total) in weight {
        if best.is_none_or(|(_, best_total)| total > best_total) {
            best = Some((node, total));
        }
    }
    best.filter(|(_, total)| *total >= MAIN_BLOCK_MIN_TEXT).map(|(node, _)| node)
}

fn class_name(dom: &Dom, elem: Node) -> String {
    dom.get_or_empty(elem, "class").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// When pruning every match would gut the frame: keep the wrappers of its main text block and
/// the blocks of the same component, and remove the clear page chrome beside the text.
fn prune_beside_content(dom: &mut Dom, tree: Node, matches: &[Node], old_len: usize) {
    let Some(main) = main_text_block(dom, tree) else { return };
    let mut wrappers: HashSet<Node> = dom.ancestors(main).into_iter().collect();
    wrappers.insert(main);
    let protected: Vec<Node> = matches.iter().copied().filter(|elem| wrappers.contains(elem)).collect();
    let names: HashSet<String> =
        protected.iter().filter(|elem| dom.has(**elem, "class")).map(|elem| class_name(dom, *elem)).collect();
    let mut doomed: Vec<Node> = matches
        .iter()
        .copied()
        .filter(|elem| {
            !protected.contains(elem)
                && !names.contains(&class_name(dom, *elem))
                && (CHROME_CLASS.is_match(dom.get_or_empty(*elem, "class"))
                    || CHROME_ID.is_match(dom.get_or_empty(*elem, "id")))
        })
        .collect();
    for elem in dom.iter(tree) {
        let role = dom.get_or_empty(elem, "role").to_lowercase();
        if matches!(role.as_str(), "dialog" | "alertdialog") && !wrappers.contains(&elem) && !doomed.contains(&elem) {
            doomed.push(elem);
        }
    }
    let set: HashSet<Node> = doomed.iter().copied().collect();
    let outer: Vec<Node> =
        doomed.iter().copied().filter(|elem| !dom.ancestors(*elem).iter().any(|a| set.contains(a))).collect();
    let removed: usize = outer.iter().map(|elem| text_len(dom, *elem)).sum();
    if !outer.is_empty() && (old_len as f64 - removed as f64) > old_len as f64 / 7.0 {
        for elem in outer {
            delete_element(dom, elem, true);
        }
    }
}

/// The link texts' total length, their number, how many are short, and the texts.
fn collect_link_info(dom: &Dom, links: &[Node]) -> (usize, usize, usize, Vec<String>) {
    let texts: Vec<String> =
        links.iter().map(|link| trim(&dom.text_content(*link))).filter(|text| !text.is_empty()).collect();
    let lengths: Vec<usize> = texts.iter().map(|text| char_len(text)).collect();
    let short = lengths.iter().filter(|length| **length < 10).count();
    (lengths.iter().sum(), texts.len(), short, texts)
}

/// A document listing (every link alone in its paragraph), not a farm (links running together).
/// A link's text long enough to be a headline or a menu entry, not a linked word inside a sentence
/// (counted without whitespace).
pub const LINK_TEXT_MIN_CHARS: usize = 15;

/// A link to another page: not to a place on this one, a script, an address or a phone number.
fn links_elsewhere(target: &str, url: Option<&str>) -> bool {
    let target = target.trim_matches(py_isspace);
    if target.is_empty() || ["#", "javascript:", "mailto:", "tel:"].iter().any(|start| target.starts_with(start)) {
        return false;
    }
    let Some(url) = url.filter(|url| !url.is_empty()) else { return true };
    let defragged = |url: &str| url.split_once('#').map_or(url, |(base, _)| base).trim_end_matches('/').to_owned();
    defragged(&join(url, target)) != defragged(url)
}

/// Text without its whitespace: a link's text and the extracted text break lines and join inline
/// parts differently.
fn unspaced(text: &str) -> String {
    text.chars().filter(|ch| !py_isspace(*ch)).collect()
}

fn longest_first(left: &str, right: &str) -> std::cmp::Ordering {
    char_len(right).cmp(&char_len(left)).then_with(|| left.cmp(right))
}

/// The texts of a tree's links to other pages (`href`, or `target` once converted) without
/// whitespace, indexed by their first `LINK_TEXT_MIN_CHARS` characters, longest first.
pub fn page_link_texts(dom: &Dom, tree: Node, url: Option<&str>) -> HashMap<String, Vec<String>> {
    let mut texts: Vec<String> = dom
        .iter_tags(tree, &["a", "ref"])
        .into_iter()
        .filter(|elem| {
            let target = dom.get(*elem, "href").filter(|href| !href.is_empty()).or_else(|| dom.get(*elem, "target"));
            links_elsewhere(target.unwrap_or(""), url)
        })
        .map(|elem| unspaced(&dom.text_content(elem)))
        .filter(|text| char_len(text) >= LINK_TEXT_MIN_CHARS)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    texts.sort_by(|left, right| longest_first(left, right));
    let mut index: HashMap<String, Vec<String>> = HashMap::new();
    for text in texts {
        index.entry(text.chars().take(LINK_TEXT_MIN_CHARS).collect()).or_default().push(text);
    }
    index
}

/// The share of the lines' characters (whitespace aside) that are the text of links to other
/// pages: a list of headlines, a menu or a tag column reads as such once its links are gone. Each
/// line is measured on its own, longest link texts first.
pub fn link_text_share<S: AsRef<str>>(lines: &[S], link_texts: &HashMap<String, Vec<String>>) -> f64 {
    let lines: Vec<String> = lines.iter().map(|line| unspaced(line.as_ref())).filter(|line| !line.is_empty()).collect();
    let total: usize = lines.iter().map(|line| char_len(line)).sum();
    if total == 0 || link_texts.is_empty() {
        return 0.0;
    }
    let mut covered = 0;
    for line in &lines {
        let bounds: Vec<usize> = line.char_indices().map(|(at, _)| at).chain([line.len()]).collect();
        let chars = bounds.len() - 1;
        let mut found: HashSet<&str> = HashSet::new();
        for start in 0..(chars + 1).saturating_sub(LINK_TEXT_MIN_CHARS) {
            if let Some(texts) = link_texts.get(&line[bounds[start]..bounds[start + LINK_TEXT_MIN_CHARS]]) {
                found.extend(texts.iter().map(String::as_str));
            }
        }
        let mut found: Vec<&str> = found.into_iter().collect();
        found.sort_by(|left, right| longest_first(left, right));
        let mut rest = line.clone();
        for text in found {
            rest = rest.replace(text, "");
        }
        covered += chars - char_len(&rest);
    }
    covered as f64 / total as f64
}

fn is_paragraph_listing(dom: &Dom, links: &[Node]) -> bool {
    links.iter().all(|link| match dom.parent(*link) {
        Some(parent) => {
            dom.is(parent, "p") && dom.descendants(parent).into_iter().filter(|sub| dom.is(*sub, "ref")).count() <= 1
        }
        None => false,
    })
}

static SENTENCE_END: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("[.!?][\"'’”)]?$"));

/// A paragraph that is a complete sentence is prose even when a link spans it.
fn is_linked_sentence(dom: &Dom, element: Node, text: &str) -> bool {
    dom.is(element, "p") && text.split_whitespace().count() >= 12 && SENTENCE_END.is_match(text)
}

fn descendants_tagged(dom: &Dom, node: Node, tag: &str) -> Vec<Node> {
    dom.descendants(node).into_iter().filter(|sub| dom.is(*sub, tag)).collect()
}

/// Whether a section rich in links is boilerplate, and whether it is short with links.
pub fn link_density_test(dom: &Dom, element: Node, favor_precision: bool) -> (bool, bool) {
    let links = descendants_tagged(dom, element, "ref");
    if links.is_empty() {
        return (false, false);
    }
    if !descendants_tagged(dom, element, "graphic").is_empty() {
        return (false, false);
    }
    let text = trim(&dom.text_content(element));
    let text_length = char_len(&text);
    if links.len() == 1 && !is_linked_sentence(dom, element, &text) {
        let threshold = if favor_precision { 10 } else { 100 };
        let link_text = char_len(&trim(&dom.text_content(links[0])));
        if link_text > threshold && link_text as f64 > text_length as f64 * 0.9 {
            return (true, false);
        }
    }
    let limit = if dom.is(element, "p") {
        if dom.next(element).is_none() { 60 } else { 30 }
    } else if dom.next(element).is_none() {
        300
    } else {
        100
    };
    if text_length < limit {
        let (link_len, count, short, _) = collect_link_info(dom, &links);
        if count == 0 {
            return (true, false);
        }
        let boilerplate = link_len as f64 > text_length as f64 * 0.8
            || (count > 1 && short as f64 / count as f64 > 0.8 && link_len as f64 > text_length as f64 * 0.02);
        return (boilerplate, true);
    }
    if links.len() > 4 {
        let (link_len, count, _, _) = collect_link_info(dom, &links);
        if link_len as f64 > text_length as f64 * crate::utils::LINK_FARM_RATIO
            && link_len < 100 * count
            && !is_paragraph_listing(dom, &links)
        {
            return (true, false);
        }
    }
    (false, false)
}

/// Whether a table rich in links is boilerplate.
pub fn link_density_test_tables(dom: &Dom, element: Node) -> bool {
    let links = descendants_tagged(dom, element, "ref");
    if links.is_empty() {
        return false;
    }
    let length = trimmed_len(dom, element);
    if length < 200 {
        return false;
    }
    let (link_len, _, _, _) = collect_link_info(dom, &links);
    if length < 1000 { link_len as f64 > 0.8 * length as f64 } else { link_len as f64 > 0.5 * length as f64 }
}

/// Remove the `tagname` elements of `subtree` that are boilerplate by their link density.
pub fn delete_by_link_density(
    dom: &mut Dom,
    subtree: Node,
    tagname: &str,
    backtracking: bool,
    favor_precision: bool,
) -> Node {
    let len_threshold = if favor_precision { 200 } else { 100 };
    let depth_threshold = if favor_precision { 1 } else { 3 };
    let mut deletions: Vec<Node> = Vec::new();
    for elem in dom.iter_tags(subtree, &[tagname]) {
        let (result, short_with_links) = link_density_test(dom, elem, favor_precision);
        if result
            || (backtracking
                && short_with_links
                && dom.len(elem) >= depth_threshold
                && trimmed_len(dom, elem) < len_threshold)
        {
            let parent = dom.parent(elem);
            if tagname == "p" && parent.is_some_and(|parent| matches!(dom.tag(parent), "item" | "td" | "th")) {
                continue;
            }
            if !deletions.contains(&elem) {
                deletions.push(elem);
            }
        }
    }
    for elem in deletions {
        delete_element(dom, elem, true);
    }
    subtree
}

// ---- calls to action ----

static SOCIAL_HOST: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        r"(?:^|\.)(?:facebook|instagram|linkedin|twitter|x|tiktok|youtube|pinterest|threads)\.(?:com|net)(?:\.[a-z]{2})?$",
    )
});
static SOCIAL_PROFILE_PATH: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        r"^/(?:(?:groups|company|channel|c|user|in|pages)/)?(?!(?:watch|shorts|status|p|reels?|videos?|photos?|posts?|stor(?:y|ies)|hashtag|search|events?|sharer?|intent|embed)(?:[/.]|$))@?([^/]+)/?$",
    )
});
static NOT_ALNUM: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("[^a-z0-9]+"));
const SITE_NAME_MIN_CHARS: usize = 4;
static NEWSLETTER_LINK: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i("news-?letter"));
static SUBSCRIBE_LINK: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i("subscri|sign-?up|mailing-?list"));
static NOTICE: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled_i(r"^\W*(?:©|copyright\b)(?=.*\b(?:19|20)\d{2}\b)|\ball rights reserved\b"));
const TRAILING_CALL_MAX_CHARS: usize = 300;
const TRAILING_BLOCKS: &[&str] =
    &["p", "head", "item", "quote", "div", "li", "h1", "h2", "h3", "h4", "h5", "h6", "blockquote"];

fn same_site(host: &str, page_host: &str) -> bool {
    let host = host.strip_prefix("www.").unwrap_or(host);
    let page_host = page_host.strip_prefix("www.").unwrap_or(page_host);
    host == page_host || host.ends_with(&format!(".{page_host}")) || page_host.ends_with(&format!(".{host}"))
}

/// Host, path and fragment of a link; empty for an address that does not split.
fn link_parts(target: &str) -> (String, String, String) {
    match crate::urls::split(target.trim()) {
        Some(parts) => (casefold(&parts.hostname().unwrap_or_default()), parts.path, parts.fragment),
        None => (String::new(), String::new(), String::new()),
    }
}

fn addresses(dom: &Dom, elem: Node) -> Vec<String> {
    dom.iter_tags(elem, &["ref", "a"])
        .into_iter()
        .map(|link| {
            dom.get(link, "href")
                .filter(|href| !href.is_empty())
                .or_else(|| dom.get(link, "target"))
                .unwrap_or("")
                .to_owned()
        })
        .collect()
}

fn site_handle(handle: &str, page_host: Option<&str>) -> bool {
    let handle = NOT_ALNUM.replace_all(&handle.to_lowercase(), "").into_owned();
    let Some(page_host) = page_host.filter(|host| !host.is_empty()) else { return false };
    if handle.is_empty() {
        return false;
    }
    let host = page_host.to_lowercase();
    for label in host.strip_prefix("www.").unwrap_or(&host).split('.') {
        let name = NOT_ALNUM.replace_all(label.strip_prefix("the").unwrap_or(label), "").into_owned();
        if char_len(&name) >= SITE_NAME_MIN_CHARS
            && (handle.contains(&name) || (char_len(&handle) >= SITE_NAME_MIN_CHARS && name.contains(&handle)))
        {
            return true;
        }
        if !name.is_empty() && char_len(&name) < SITE_NAME_MIN_CHARS && handle.starts_with(&name) {
            return true;
        }
    }
    false
}

fn own_site(host: &str, page_host: Option<&str>) -> bool {
    host.is_empty() || page_host.is_some_and(|page_host| same_site(host, &page_host.to_lowercase()))
}

/// A link to a social-network profile of the site, to a newsletter, or to the site's own
/// subscription page.
pub fn is_call_to_action(target: &str, page_host: Option<&str>) -> bool {
    let (host, path, fragment) = link_parts(target);
    if host.is_empty() && path.is_empty() && fragment.is_empty() {
        return false;
    }
    if SOCIAL_HOST.is_match(&host) {
        return match SOCIAL_PROFILE_PATH.captures(&path) {
            Some(groups) => groups[1].is_some_and(|(start, end)| site_handle(&path[start..end], page_host)),
            None => false,
        };
    }
    let place = format!("{path}#{fragment}");
    own_site(&host, page_host) && (NEWSLETTER_LINK.is_match(&place) || SUBSCRIBE_LINK.is_match(&place))
}

fn home_page(target: &str, page_host: Option<&str>) -> bool {
    let (host, path, _) = link_parts(target);
    !host.is_empty() && own_site(&host, page_host) && matches!(path.as_str(), "" | "/")
}

fn trailing_call(dom: &Dom, elem: Node, page_host: Option<&str>) -> bool {
    let text = trim(&dom.text_content(elem));
    if char_len(&text) > TRAILING_CALL_MAX_CHARS {
        return false;
    }
    NOTICE.is_match(&text) || addresses(dom, elem).iter().any(|target| is_call_to_action(target, page_host))
}

fn call_list(dom: &Dom, elem: Node, page_host: Option<&str>) -> bool {
    let items: Vec<Node> =
        dom.children(elem).iter().copied().filter(|item| matches!(dom.tag(*item), "item" | "li")).collect();
    if items.len() < 2 {
        return false;
    }
    let mut calls = 0;
    for item in &items {
        let targets = addresses(dom, *item);
        if targets.is_empty() || trimmed_len(dom, *item) > TRAILING_CALL_MAX_CHARS / 2 {
            return false;
        }
        if trailing_call(dom, *item, page_host) || targets.iter().all(|target| home_page(target, page_host)) {
            calls += 1;
        }
    }
    calls * 2 >= items.len()
}

const MINOR_BLOCK_MAX_WORDS: usize = 8;

fn minor_block(text: &str) -> bool {
    text.split_whitespace().count() <= MINOR_BLOCK_MAX_WORDS
        && !text.ends_with(['.', '!', '?', '…', '"', '\u{201d}', '\u{2019}'])
}

fn short_linked(dom: &Dom, elem: Node) -> bool {
    trimmed_len(dom, elem) <= TRAILING_CALL_MAX_CHARS && !addresses(dom, elem).is_empty()
}

const RELATED_LIST_ITEM_MAX_CHARS: usize = 150;

/// Delete a related-stories label and the list of links right under it.
pub fn prune_related_lists(dom: &mut Dom, tree: Node) {
    let labels: Vec<Node> = dom
        .iter_tags(tree, TRAILING_BLOCKS)
        .into_iter()
        .filter(|elem| RELATED_LABEL.matches_start(&trim(&dom.text_content(*elem))))
        .collect();
    for label in labels {
        let Some(following) = dom.next(label) else { continue };
        if !matches!(dom.tag(following), "list" | "ul" | "ol") {
            continue;
        }
        let items: Vec<Node> =
            dom.children(following).iter().copied().filter(|item| matches!(dom.tag(*item), "item" | "li")).collect();
        if !items.is_empty()
            && items
                .iter()
                .all(|item| !addresses(dom, *item).is_empty() && trimmed_len(dom, *item) <= RELATED_LIST_ITEM_MAX_CHARS)
        {
            delete_element(dom, following, true);
            delete_element(dom, label, true);
        }
    }
}

/// Delete the calls to action and the copyright notice that end an article, unless they would
/// hold half the text or leave less than `min_size` characters.
pub fn prune_trailing_calls(dom: &mut Dom, tree: Node, url: Option<&str>, min_size: usize) {
    let page_host = url.and_then(crate::urls::split).and_then(|parts| parts.hostname());
    let page_host = page_host.as_deref();
    let blocks: Vec<Node> = dom
        .iter_tags(tree, TRAILING_BLOCKS)
        .into_iter()
        .filter(|elem| {
            *elem != tree
                && !dom.descendants(*elem).into_iter().any(|sub| TRAILING_BLOCKS.contains(&dom.tag(sub)))
                && !trim(&dom.text_content(*elem)).is_empty()
        })
        .collect();
    let mut furniture: Vec<Node> = Vec::new();
    let mut teasers: Vec<Node> = Vec::new();
    let mut index = blocks.len() as isize - 1;
    while index >= 0 {
        let block = blocks[index as usize];
        let parent = dom.parent(block);
        let text = trim(&dom.text_content(block));
        if matches!(dom.tag(block), "item" | "li")
            && let Some(parent) = parent
            && call_list(dom, parent, page_host)
        {
            furniture.push(parent);
            while index >= 0 && dom.ancestors(blocks[index as usize]).contains(&parent) {
                index -= 1;
            }
            continue;
        }
        if trailing_call(dom, block, page_host) {
            furniture.push(block);
        } else if RELATED_LABEL.matches_start(&text) {
            furniture.append(&mut teasers);
        } else if short_linked(dom, block) {
            if !(text.split_whitespace().count() >= 12 && SENTENCE_END.is_match(&text)) {
                teasers.push(block);
            }
        } else if !(RE_FILTER.matches_start(&text) || minor_block(&text)) {
            break;
        }
        index -= 1;
    }
    let total = trimmed_len(dom, tree);
    let gone: usize = furniture.iter().map(|elem| trimmed_len(dom, *elem)).sum();
    if !furniture.is_empty() && 2 * gone < total && total - gone >= min_size {
        for elem in furniture {
            delete_element(dom, elem, true);
        }
    }
}

// ---- text nodes ----

fn trimmed_or_none(text: Option<&str>) -> Option<String> {
    text.map(trim).filter(|text| !text.is_empty())
}

/// Convert, format and probe a potential text element; None when it holds nothing to keep.
pub fn handle_textnode(
    dom: &mut Dom,
    elem: Node,
    options: &Options,
    comments_fix: bool,
    preserve_spaces: bool,
) -> Option<Node> {
    if dom.is(elem, "graphic") && image_src(dom, elem).is_some() {
        return Some(elem);
    }
    let blank =
        |dom: &Dom| dom.is_empty(elem) && dom.text_or_empty(elem).is_empty() && dom.tail_or_empty(elem).is_empty();
    if dom.is(elem, "done") || (blank(dom) && (comments_fix || !separates_inline(dom, elem))) {
        return None;
    }
    if !comments_fix && dom.is(elem, "lb") {
        if !preserve_spaces {
            let tail = trimmed_or_none(dom.tail(elem));
            dom.set_tail(elem, tail);
        }
        return Some(elem);
    }
    if dom.text_or_empty(elem).is_empty() && dom.is_empty(elem) {
        let tail = dom.tail(elem).map(str::to_owned);
        dom.set_text(elem, tail);
        dom.set_tail(elem, Some(String::new()));
        if comments_fix && dom.is(elem, "lb") {
            dom.set_tag(elem, "p");
        }
    }
    if !preserve_spaces {
        let text = trimmed_or_none(dom.text(elem));
        dom.set_text(elem, text);
        if dom.tail(elem).is_some_and(|tail| !tail.is_empty()) {
            let tail = trimmed_or_none(dom.tail(elem));
            dom.set_tail(elem, tail);
        }
    }
    if (dom.text_or_empty(elem).is_empty() && textfilter(dom, elem))
        || (options.dedup && duplicate_test(dom, elem, options))
    {
        return None;
    }
    Some(elem)
}

/// Convert, format and probe a potential text element (light format).
pub fn process_node(dom: &mut Dom, elem: Node, options: &Options) -> Option<Node> {
    if dom.is(elem, "done")
        || (dom.is_empty(elem) && dom.text_or_empty(elem).is_empty() && dom.tail_or_empty(elem).is_empty())
    {
        return None;
    }
    let (text, tail) = (trimmed_or_none(dom.text(elem)), trimmed_or_none(dom.tail(elem)));
    dom.set_text(elem, text);
    dom.set_tail(elem, tail);
    if !dom.is(elem, "lb") && dom.text(elem).is_none() && dom.tail(elem).is_some() && dom.is_empty(elem) {
        let tail = dom.tail(elem).map(str::to_owned);
        dom.set_text(elem, tail);
        dom.set_tail(elem, None);
    }
    if (dom.text(elem).is_some() || dom.tail(elem).is_some())
        && (textfilter(dom, elem) || (options.dedup && duplicate_test(dom, elem, options)))
    {
        return None;
    }
    Some(elem)
}

// ---- conversions ----

/// The start number of an ordered list if it is valid and not the default 1.
fn list_start(dom: &Dom, elem: Node) -> Option<String> {
    // reversed lists count down, which the outputs cannot render
    if dom.get(elem, "rend") != Some("ol") || dom.has(elem, "reversed") {
        return None;
    }
    let start = crate::utils::python_int(dom.get(elem, "start")?)?;
    // CommonMark takes 0 to 999999999 as list numbers, wrapped and nested items can be numbered too
    let items = dom.iter_tags(elem, &["item"]).len() as i64;
    let last = start.checked_add((items - 1).max(0))?;
    (start != 1 && start >= 0 && last < 1_000_000_000).then(|| start.to_string())
}

/// `ul`, `ol` and `dl` as lists of items, and the start number of a list checked.
fn convert_lists(dom: &mut Dom, elem: Node) {
    if !dom.is(elem, "list") {
        let tag = dom.tag(elem).to_owned();
        dom.set(elem, "rend", &tag);
        dom.set_tag(elem, "list");
        let mut counter = 1;
        for sub in dom.iter_tags(elem, &["dd", "dt", "li"]) {
            if sub == elem {
                continue;
            }
            let tag = dom.tag(sub).to_owned();
            if matches!(tag.as_str(), "dd" | "dt") {
                dom.set(sub, "rend", &format!("{tag}-{counter}"));
                if tag == "dd" {
                    counter += 1;
                }
            }
            dom.set_tag(sub, "item");
        }
    }
    let start = list_start(dom, elem);
    dom.remove_attr(elem, "start");
    if let Some(start) = start {
        dom.set(elem, "start", &start);
    }
}

static HLJS: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(".//span[starts-with(@class,'hljs')]"));

fn convert_quotes(dom: &mut Dom, elem: Node) {
    if dom.is(elem, "blockquote") {
        dom.remove_attr(elem, "lang");
    }
    let is_pre = dom.is(elem, "pre");
    let hljs = if is_pre { HLJS.select(dom, elem) } else { Vec::new() };
    for sub in &hljs {
        dom.clear_attrs(*sub);
    }
    let is_code = is_pre
        && ((dom.len(elem) == 1 && dom.is(dom.children(elem)[0], "span"))
            || !hljs.is_empty()
            || CODE_INDICATORS.iter().any(|indicator| dom.text_or_empty(elem).contains(indicator)));
    if is_pre && !is_code {
        dom.set(elem, "rend", "pre");
    }
    dom.set_tag(elem, if is_code { "code" } else { "quote" });
}

fn is_permalink_anchor(dom: &Dom, element: Node) -> bool {
    let target = dom.get_or_empty(element, "href");
    target.starts_with('#')
        && target.len() > 1
        && dom
            .get_or_empty(element, "class")
            .split_whitespace()
            .any(|token| matches!(token, "headerlink" | "doc-anchor"))
}

fn convert_headings(dom: &mut Dom, elem: Node) {
    let tag = dom.tag(elem).to_owned();
    dom.clear_attrs(elem);
    dom.set(elem, "rend", &tag);
    dom.set_tag(elem, "head");
}

fn convert_details(dom: &mut Dom, elem: Node) {
    dom.set_tag(elem, "div");
    for sub in dom.iter_tags(elem, &["summary"]) {
        dom.set_tag(sub, "head");
    }
}

fn convert(dom: &mut Dom, elem: Node) {
    match dom.tag(elem) {
        "dl" | "list" | "ol" | "ul" => convert_lists(dom, elem),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => convert_headings(dom, elem),
        "br" | "hr" => dom.set_tag(elem, "lb"),
        "blockquote" | "pre" => convert_quotes(dom, elem),
        "del" | "s" | "strike" => {
            dom.set_tag(elem, "del");
            dom.set(elem, "rend", "overstrike");
        }
        "details" => convert_details(dom, elem),
        _ => {}
    }
}

const CONVERTED: &[&str] = &[
    "dl",
    "list",
    "ol",
    "ul",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "br",
    "hr",
    "blockquote",
    "pre",
    "del",
    "s",
    "strike",
    "details",
];

/// Replace a link's tag and attributes: `ref` with its resolved target.
fn convert_link(dom: &mut Dom, elem: Node, base_url: Option<&str>) {
    dom.set_tag(elem, "ref");
    let target = dom.get(elem, "href").map(str::to_owned);
    dom.clear_attrs(elem);
    // javascript: targets are not URLs, keep the link text only
    let script = |target: &str| target.trim_start_matches(py_isspace).to_lowercase().starts_with("javascript:");
    if let Some(target) = target.filter(|target| !target.is_empty() && !script(target)) {
        let resolved = match base_url.filter(|base| !base.is_empty()) {
            Some(base) => Some(safe_relative_url(base, &target)).filter(|joined| !joined.is_empty()).unwrap_or(target),
            None => target,
        };
        dom.set(elem, "target", &resolved);
    }
}

/// A table holding line numbers and code replaced by a code element.
fn convert_line_numbered_code(dom: &mut Dom, table: Node) {
    let Some(parent) = dom.parent(table) else { return };
    let child_rows = |dom: &Dom, node: Node| -> Vec<Node> {
        dom.children(node).iter().copied().filter(|child| dom.is(*child, "tr")).collect()
    };
    let mut rows = child_rows(dom, table);
    for tbody in dom.children(table).iter().copied().filter(|child| dom.is(*child, "tbody")) {
        rows.extend(child_rows(dom, tbody));
    }
    let cells: Vec<Node> = match rows.as_slice() {
        [row] => dom.children(*row).iter().copied().filter(|cell| dom.is(*cell, "td")).collect(),
        _ => Vec::new(),
    };
    let [numbers, code_cell] = cells[..] else { return };
    // the first cell only holds consecutive line numbers, one per code line
    let joined = dom.itertext(numbers).join(" ");
    let numbers: Vec<&str> = joined.split(py_isspace).filter(|part| !part.is_empty()).collect();
    let Some(first) = numbers.first().filter(|first| first.bytes().all(|byte| byte.is_ascii_digit())) else { return };
    let Ok(first) = first.parse::<u128>() else { return };
    if !numbers
        .iter()
        .enumerate()
        .all(|(index, number)| first.checked_add(index as u128).map(|n| n.to_string()).as_deref() == Some(*number))
    {
        return;
    }
    let lines: Vec<String> = match dom.iter_tags(code_cell, &["pre"]).into_iter().find(|pre| *pre != code_cell) {
        Some(pre) => dom.text_content(pre).trim_matches('\n').split('\n').map(str::to_owned).collect(),
        None => dom
            .iter_tags(code_cell, &["div", "p"])
            .into_iter()
            .filter(|line| *line != code_cell)
            .filter(|line| dom.iter_tags(*line, &["div", "p"]).iter().all(|inner| inner == line))
            .map(|line| dom.text_content(line))
            .collect(),
    };
    if lines.len() != numbers.len() {
        return;
    }
    let code = dom.element("code");
    dom.set_text(code, Some(lines.join("\n")));
    let tail = dom.tail(table).filter(|tail| !tail.trim_matches(py_isspace).is_empty()).map(str::to_owned);
    dom.set_tail(code, tail);
    let index = dom.index(table).expect("a child");
    dom.remove(table);
    dom.insert(parent, index, code);
}

/// Simplify the markup and convert the HTML tags the extraction reads to its own.
pub fn convert_tags(dom: &mut Dom, tree: Node, options: &Options, url: Option<&str>) -> Node {
    for heading in dom.iter_tags(tree, &["h1", "h2", "h3", "h4", "h5", "h6"]) {
        for anchor in dom.iter_tags(heading, &["a"]) {
            if dom.parent(anchor).is_none() || !is_permalink_anchor(dom, anchor) {
                continue;
            }
            let mut parent = dom.parent(anchor);
            delete_element(dom, anchor, true);
            while let Some(wrapper) = parent {
                if wrapper == heading || !dom.text_or_empty(wrapper).is_empty() || !dom.is_empty(wrapper) {
                    break;
                }
                parent = dom.parent(wrapper);
                delete_element(dom, wrapper, true);
            }
        }
    }
    if !options.links {
        let containers: &[&str] = if options.tables { &["div", "li", "p", "table"] } else { &["div", "li", "p"] };
        for elem in dom.iter_tags(tree, &["a"]) {
            let container = dom.ancestors(elem).into_iter().find(|ancestor| containers.contains(&dom.tag(*ancestor)));
            if container.is_some_and(|container| container != tree) {
                dom.set_tag(elem, "ref");
            }
        }
        dom.strip_tags(tree, |tag| tag == "a");
    } else {
        for elem in dom.iter_tags(tree, &["a", "ref"]) {
            convert_link(dom, elem, url);
        }
    }
    for elem in dom.iter_tags(tree, &["strong"]) {
        if dom.get_or_empty(elem, "class").contains("schema-faq-question") {
            dom.clear_attrs(elem);
            dom.set(elem, "rend", "h3");
            dom.set_tag(elem, "head");
        }
    }
    for elem in dom.iter_tags(tree, &["sub", "sup"]) {
        if dom.text_or_empty(elem).is_empty() && dom.is_empty(elem) {
            delete_element(dom, elem, true);
        }
    }
    if options.formatting {
        for elem in dom.iter(tree) {
            if let Some((_, rend)) = REND_TAGS.iter().find(|(tag, _)| dom.is(elem, tag)) {
                dom.clear_attrs(elem);
                dom.set(elem, "rend", rend);
                dom.set_tag(elem, "hi");
            }
        }
    } else {
        dom.strip_tags(tree, |tag| REND_TAGS.iter().any(|(rend_tag, _)| *rend_tag == tag));
    }
    dom.strip_tags(tree, |tag| tag == "q");
    // code highlighters (Pygments linenos=table, Crayon/Urvanov) lay out code as a one-row table:
    // line numbers in the first cell, code in the second
    for table in dom.iter_tags(tree, &["table"]) {
        convert_line_numbered_code(dom, table);
    }
    for elem in dom.iter(tree) {
        if CONVERTED.contains(&dom.tag(elem)) {
            convert(dom, elem);
        }
    }
    if options.images {
        for elem in dom.iter_tags(tree, &["img"]) {
            if image_src(dom, elem).is_none() {
                let source =
                    dom.ancestors(elem).into_iter().find(|ancestor| dom.is(*ancestor, "source")).or_else(|| {
                        dom.preceding_siblings(elem).into_iter().find(|sibling| dom.is(*sibling, "source"))
                    });
                if let Some(source) = source {
                    for attr in ["srcset", "data-srcset"] {
                        if let Some(value) = dom.get(source, attr).filter(|value| !value.is_empty()).map(str::to_owned)
                        {
                            dom.set(elem, attr, &value);
                        }
                    }
                }
            }
            dom.set_tag(elem, "graphic");
        }
        if options.links {
            for reference in dom.iter_tags(tree, &["ref"]) {
                let graphics = dom.iter_tags(reference, &["graphic"]);
                for graphic in &graphics {
                    if let Some(tail) = dom.tail(*graphic).filter(|tail| !tail.is_empty()).map(str::to_owned) {
                        match (dom.previous(*graphic), dom.parent(*graphic)) {
                            (Some(previous), _) => {
                                let joined = format!("{}{tail}", dom.tail_or_empty(previous));
                                dom.set_tail(previous, Some(joined));
                            }
                            (None, Some(parent)) => {
                                let joined = format!("{}{tail}", dom.text_or_empty(parent));
                                dom.set_text(parent, Some(joined));
                            }
                            _ => {}
                        }
                        dom.set_tail(*graphic, None);
                    }
                    dom.add_previous(reference, *graphic);
                }
                if !graphics.is_empty() && dom.text_content(reference).trim().is_empty() {
                    delete_element(dom, reference, true);
                }
            }
        }
    }
    tree
}

#[cfg(test)]
pub(crate) mod tests;
