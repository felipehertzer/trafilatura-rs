//! Metadata of a page: meta tags and OpenGraph, JSON-LD, then the page itself for the title, the
//! byline and the story's own credit; the URL, host and site name; the image.
//!

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::baseline::{block_text, parse_lenient_json};
use crate::courlan::clean::normalized;
use crate::decoding::decode_file;
use crate::htmldate::{end_of_iso_day, find_date};
use crate::json_metadata::{
    AUTHOR_LEGAL_FORMS, HTML_STRIP_TAGS, NAME_PARTICLES, extract_json, extract_json_breadcrumbs,
    extract_json_parse_error, is_lower, normalize_authors, normalize_json, normalize_json_values, title_case,
};
use crate::parse::load_html;
use crate::pattern::Pattern;
use crate::settings::{DateParams, Document};
use crate::tree::{Dom, Node};
use crate::urls;
use crate::utils::{casefold, char_len, line_processing, trim};
use crate::xmlout::unescape_html;
use crate::xpath::XPath;
use crate::xpaths::{AUTHOR_DISCARD_XPATHS, AUTHOR_XPATHS, CATEGORIES_XPATHS, TAGS_XPATHS, TITLE_XPATHS};
use serde_json::Value;

static META_URL: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"^https?://(?:www\.|w[0-9]+\.)?([^/]+)"));
static JSON_MINIFY: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r#"("(?:\\.|[^"\\])*")|\s"#));
static JSON_WRAPPER: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        r"^\s*(?:(?://|/\*)\s*)?(?:<!\[CDATA\[|<!--)(?:\s*\*/)?|(?:(?://|/\*)\s*)?(?:\]\]>|--!?>)(?:\s*\*/)?\s*$",
    )
});
static TITLE_SPLIT: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"(?:\s+[–•·—|⁄*⋆~‹«<›»>:\-])+\s+"));
static NON_WORD: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\W+"));
const GENERIC_HOST_LABELS: &[&str] = &["blog", "blogs", "home", "info", "news", "online", "shop", "store", "web"];
static HOSTNAME: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::whole(r"(?:[\w-]+\.)+(?:[^\W\d_]{2,}|xn--[a-z\d-]+)", false));

pub const METANAME_AUTHOR: &[&str] = &[
    "article:author",
    "atc-metaauthor",
    "author",
    "authors",
    "byl",
    "citation_author",
    "creator",
    "dc.creator",
    "dc.creator.aut",
    "dc:creator",
    "dcterms.creator",
    "dcterms.creator.aut",
    "dcsext.author",
    "parsely-author",
    "rbauthors",
    "sailthru.author",
    "shareaholic:article_author_name",
];
pub const METANAME_DESCRIPTION: &[&str] = &[
    "dc.description",
    "dc:description",
    "dcterms.abstract",
    "dcterms.description",
    "description",
    "sailthru.description",
    "twitter:description",
];
pub const METANAME_PUBLISHER: &[&str] = &[
    "article:publisher",
    "citation_journal_title",
    "copyright",
    "dc.publisher",
    "dc:publisher",
    "dcterms.publisher",
    "publisher",
    "sailthru.publisher",
    "rbpubname",
];
pub const METANAME_TAG: &[&str] =
    &["citation_keywords", "dcterms.subject", "keywords", "parsely-tags", "shareaholic:keywords", "tags"];
pub const METANAME_TITLE: &[&str] = &[
    "citation_title",
    "dc.title",
    "dcterms.title",
    "fb_title",
    "headline",
    "parsely-title",
    "sailthru.title",
    "shareaholic:title",
    "rbtitle",
    "title",
    "twitter:title",
];
pub const METANAME_IMAGE: &[&str] =
    &["image", "og:image", "og:image:url", "og:image:secure_url", "twitter:image", "twitter:image:src"];
const PROPERTY_AUTHOR: &[&str] = &["author", "article:author"];
const OG_AUTHOR: &[&str] = &["og:author", "og:article:author"];
const BACKUP_ORDER: &[&str] = &["application-name", "twitter:site"];

/// The field a meta tag fills, by the attribute naming it and that name.
fn meta_field(attr: &str, key: &str) -> Option<&'static str> {
    match attr {
        "property" => {
            if key == "article:tag" {
                Some("tags")
            } else if key == "article:publisher" {
                Some("sitename")
            } else if PROPERTY_AUTHOR.contains(&key) {
                Some("author")
            } else if METANAME_IMAGE.contains(&key) && !key.starts_with("og:") {
                Some("image")
            } else {
                None
            }
        }
        "name" => {
            if METANAME_AUTHOR.contains(&key) {
                Some("author")
            } else if METANAME_TITLE.contains(&key) {
                Some("title")
            } else if METANAME_DESCRIPTION.contains(&key) {
                Some("description")
            } else if METANAME_PUBLISHER.contains(&key) {
                Some("sitename")
            } else if METANAME_IMAGE.contains(&key) {
                Some("image")
            } else if key == "twitter:url" {
                Some("url")
            } else if matches!(key, "twitter:site" | "application-name") {
                Some("backup")
            } else if METANAME_TAG.contains(&key) {
                Some("tags")
            } else {
                None
            }
        }
        "itemprop" => match key {
            "author" => Some("author"),
            "description" => Some("description"),
            "headline" => Some("title"),
            _ => None,
        },
        _ => None,
    }
}

fn field_mut<'a>(metadata: &'a mut Document, field: &str) -> Option<&'a mut Option<String>> {
    match field {
        "title" => Some(&mut metadata.title),
        "author" => Some(&mut metadata.author),
        "url" => Some(&mut metadata.url),
        "description" => Some(&mut metadata.description),
        "sitename" => Some(&mut metadata.sitename),
        "image" => Some(&mut metadata.image),
        "pagetype" => Some(&mut metadata.pagetype),
        _ => None,
    }
}

fn opengraph(dom: &Dom, tree: Node, metadata: &mut Document) {
    for elem in head_metas(dom, tree) {
        let property = dom.get_or_empty(elem, "property");
        if !property.starts_with("og:") {
            continue;
        }
        let content = dom.get_or_empty(elem, "content");
        if content.is_empty() || content.chars().all(char::is_whitespace) {
            continue;
        }
        match property {
            "og:type" => metadata.pagetype = Some(content.to_lowercase()),
            "og:description" => metadata.description = Some(HTML_STRIP_TAGS.replace_all(content, "").into_owned()),
            "og:title" => metadata.title = Some(content.to_owned()),
            "og:site_name" => metadata.sitename = Some(content.to_owned()),
            "og:image" | "og:image:url" | "og:image:secure_url" => metadata.image = Some(content.to_owned()),
            "og:url" if metadata.url.is_none() && urls::is_valid_url(content) => {
                metadata.url = Some(content.to_owned())
            }
            _ if OG_AUTHOR.contains(&property) => metadata.author = normalize_authors(None, content),
            _ => {}
        }
    }
}

/// The `<meta>` children of every `<head>`.
fn head_metas(dom: &Dom, tree: Node) -> Vec<Node> {
    dom.iter_tags(tree, &["head"])
        .into_iter()
        .flat_map(|head| dom.children(head).iter().copied().filter(|child| dom.is(*child, "meta")).collect::<Vec<_>>())
        .collect()
}

/// "Last, First" from a citation_author tag as "First Last".
fn invert_citation_name(name: &str) -> String {
    if let Some((last, first)) = name.split_once(',') {
        let (last, first) = (last.trim(), first.trim());
        if !last.is_empty()
            && !first.is_empty()
            && !first.contains(',')
            && (!last.contains(' ') || !first.contains(' '))
        {
            return format!("{first} {last}");
        }
    }
    name.to_owned()
}

/// The metadata of meta tags and OpenGraph, and a backup site name.
fn examine_meta(dom: &Dom, tree: Node) -> (Document, Option<String>) {
    let mut metadata = Document::default();
    opengraph(dom, tree, &mut metadata);
    let mut backups: Vec<(String, String)> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    // where the article:tag values are among the tags
    let mut article_tags: Vec<usize> = Vec::new();
    for elem in head_metas(dom, tree) {
        let Some(raw) = dom.get(elem, "content") else { continue };
        let content = HTML_STRIP_TAGS.replace_all(raw, "").trim().to_owned();
        let attr = ["property", "name", "itemprop"].into_iter().find(|attr| dom.has(elem, attr));
        let (Some(attr), false) = (attr, content.is_empty()) else { continue };
        let key = dom.get_or_empty(elem, attr).to_lowercase();
        let mut field = meta_field(attr, &key);
        if field.is_none() && attr == "name" && key.contains("twitter:app:name") {
            field = Some("backup");
        }
        match field {
            Some("author") => {
                let content = if key == "citation_author" { invert_citation_name(&content) } else { content };
                metadata.author = normalize_authors(metadata.author.as_deref(), &content);
            }
            Some("tags") => {
                // keyword lists hold several tags, article:tag usually one
                let content = normalize_tags(&content);
                if attr == "name" {
                    tags.extend(content.split(',').map(str::to_owned));
                } else {
                    article_tags.push(tags.len());
                    tags.push(content);
                }
            }
            Some("backup") => {
                if !backups.iter().any(|(existing, _)| *existing == key) {
                    backups.push((key, content));
                }
            }
            Some(field) => {
                if field == "url" && !urls::is_valid_url(&content) {
                    continue;
                }
                if let Some(slot) = field_mut(&mut metadata, field)
                    && slot.as_deref().is_none_or(str::is_empty)
                {
                    *slot = Some(content);
                }
            }
            None => {}
        }
    }
    // a single article:tag may hold the whole list, two parts can be a name ("Smith, John")
    if let [position] = article_tags[..]
        && tags[position].matches(',').count() > 1
    {
        let parts: Vec<String> = tags[position].split(',').map(str::to_owned).collect();
        tags.splice(position..=position, parts);
    }
    metadata.tags = tags.into_iter().filter(|tag| !tag.trim().is_empty()).collect();
    let backup = BACKUP_ORDER
        .iter()
        .find_map(|name| backups.iter().find(|(key, _)| key == name))
        .or_else(|| backups.first())
        .map(|(_, value)| value.clone());
    (metadata, backup)
}

/// Tags without the quotes around them.
pub fn normalize_tags(tags: &str) -> String {
    trim(&unescape_html(tags)).replace(['"', '\''], "")
}

static CATEGORY_FALLBACK: LazyLock<XPath> = LazyLock::new(|| {
    XPath::compiled(".//head//meta[@property=\"article:section\" or contains(@name, \"subject\")][@content]")
});
static REL_LINKS: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(".//a[@rel][@href]"));

/// The categories (`category`) or tags (`tag`) the page's links name: the links of the known
/// containers whose address holds the kind, a category meta tag, then the links marked as such.
fn extract_catstags(dom: &mut Dom, metatype: &str, tree: Node) -> Vec<String> {
    let kind = Pattern::compiled(&format!("/{}(?:y|ies|s)?/", metatype.trim_end_matches('y')));
    let expressions: &[XPath] = if metatype == "category" { &CATEGORIES_XPATHS } else { &TAGS_XPATHS };
    let mut results = Vec::new();
    for expression in expressions {
        for elem in expression.select(dom, tree) {
            if kind.is_match(dom.get_or_empty(elem, "href")) {
                results.push(block_text(dom, elem));
            }
        }
        if !results.is_empty() {
            break;
        }
    }
    if metatype == "category" && results.is_empty() {
        results.extend(
            CATEGORY_FALLBACK.select(dom, tree).iter().map(|meta| dom.get_or_empty(*meta, "content").to_owned()),
        );
    }
    if results.is_empty() {
        for elem in REL_LINKS.select(dom, tree) {
            let rel: Vec<String> =
                dom.get_or_empty(elem, "rel").to_lowercase().split_whitespace().map(str::to_owned).collect();
            if rel.iter().any(|value| value == metatype)
                && (metatype == "category" || !rel.iter().any(|value| value == "category"))
            {
                let text = block_text(dom, elem);
                if !text.is_empty() {
                    results.push(text);
                }
            }
        }
    }
    results
}

static LICENSE: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"/(by-nc-nd|by-nc-sa|by-nc|by-nd|by-sa|by|zero)/([1-9]\.[0-9])"));
static TEXT_LICENSE: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(r"(cc|creative commons) (by-nc-nd|by-nc-sa|by-nc|by-nd|by-sa|by|zero) ?([1-9]\.[0-9])?")
});
static FOOTER_LINKS: LazyLock<XPath> = LazyLock::new(|| {
    XPath::compiled(".//footer//a[@href]|.//div[contains(@class, \"footer\") or contains(@id, \"footer\")]//a[@href]")
});

/// A free license a link names: its address, else its text (only a Creative Commons one when `strict`).
fn parse_license_element(dom: &mut Dom, element: Node, strict: bool) -> Option<String> {
    let href = dom.get_or_empty(element, "href").to_owned();
    if let Some(groups) = LICENSE.captures(&href)
        && let (Some((start, end)), Some((version_start, version_end))) = (groups[1], groups[2])
    {
        return Some(format!("CC {} {}", href[start..end].to_uppercase(), &href[version_start..version_end]));
    }
    let text = block_text(dom, element);
    if text.is_empty() {
        return None;
    }
    if strict {
        return TEXT_LICENSE.find(&text).map(|(start, end)| text[start..end].to_owned());
    }
    Some(text)
}

/// The page's license: a link marked as one, else a Creative Commons link in the footer.
fn extract_license(dom: &mut Dom, tree: Node) -> Option<String> {
    for element in REL_LINKS.select(dom, tree) {
        if !dom.get_or_empty(element, "rel").to_lowercase().split_whitespace().any(|value| value == "license") {
            continue;
        }
        if let Some(license) = parse_license_element(dom, element, false) {
            return Some(license);
        }
    }
    for element in FOOTER_LINKS.select(dom, tree) {
        if let Some(license) = parse_license_element(dom, element, true) {
            return Some(license);
        }
    }
    None
}

/// The language the markup declares: `<html lang>`, the content-language meta tag, og:locale.
fn extract_language(dom: &Dom, tree: Node) -> Option<String> {
    let mut candidates: Vec<String> =
        dom.iter_tags(tree, &["html"]).iter().filter_map(|elem| dom.get(*elem, "lang")).map(str::to_owned).collect();
    let metas = dom.iter_tags(tree, &["meta"]);
    candidates.extend(
        metas
            .iter()
            .filter(|meta| dom.get_or_empty(**meta, "http-equiv").to_lowercase() == "content-language")
            .filter_map(|meta| dom.get(*meta, "content").map(str::to_owned)),
    );
    candidates.extend(
        metas
            .iter()
            .filter(|meta| dom.get_or_empty(**meta, "property").to_lowercase() == "og:locale")
            .filter_map(|meta| dom.get(*meta, "content").map(str::to_owned)),
    );
    candidates.iter().find_map(|candidate| crate::utils::language_code(candidate))
}

static LD_SCRIPTS: LazyLock<XPath> = LazyLock::new(|| {
    XPath::compiled(".//script[@type=\"application/ld+json\" or @type=\"application/settings+json\"]")
});

/// The JSON-LD scripts the breadcrumbs are read from.
static LD_JSON_SCRIPTS: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(".//script[@type=\"application/ld+json\"]"));

/// The names of breadcrumb entries leading to the home page.
const HOME_ENTRIES: &[&str] = &[
    "accueil",
    "ana sayfa",
    "anasayfa",
    "home",
    "home page",
    "homepage",
    "inicio",
    "pagina iniziale",
    "portada",
    "startseite",
    "strona główna",
    "главная",
    "главная страница",
];

/// Categories from the first JSON-LD BreadcrumbList, without the home page, the site and the page
/// itself.
fn extract_breadcrumbs(dom: &Dom, tree: Node, metadata: &Document) -> Vec<String> {
    let mut crumbs = None;
    for script in LD_JSON_SCRIPTS.select(dom, tree) {
        let text = dom.text_or_empty(script);
        if !text.contains("BreadcrumbList") {
            continue;
        }
        let Some(schema) = parse_lenient_json(&JSON_WRAPPER.replace_all(text, "")) else { continue };
        crumbs = extract_json_breadcrumbs(&normalize_json_values(schema));
        if crumbs.is_some() {
            break;
        }
    }
    let Some(crumbs) = crumbs.filter(|crumbs| !crumbs.is_empty()) else { return Vec::new() };
    let title = casefold(metadata.title.as_deref().unwrap_or_default());
    let mut skipped: HashSet<String> = HOME_ENTRIES.iter().map(|entry| (*entry).to_owned()).collect();
    skipped.insert(title.clone());
    for name in [&metadata.sitename, &metadata.hostname].into_iter().flatten().filter(|name| !name.is_empty()) {
        skipped.insert(casefold(name));
    }
    let base = metadata.url.as_deref().unwrap_or_default();
    let page = base.trim_end_matches('/');
    let count = crumbs.len();
    let mut results = Vec::new();
    for (index, (name, link)) in crumbs.into_iter().enumerate() {
        // a malformed link (an unclosed IPv6 bracket) is left out, as Python's URL functions refuse it
        let url = match &link {
            None => None,
            Some(link) if base.is_empty() => Some(link.clone()),
            Some(link) => {
                if urls::split(base).is_none() || urls::split(link).is_none() {
                    continue;
                }
                Some(urls::join(base, link))
            }
        };
        let own = match url.as_deref() {
            None => false,
            Some(url) => {
                let Some(parts) = urls::split(url) else { continue };
                parts.path.is_empty() || parts.path == "/" || url.trim_end_matches('/') == page
            }
        };
        // links to the root path or to the page; the last entry without a link or in the title is
        // the page itself
        let folded = casefold(&name);
        if own || skipped.contains(&folded) || (index + 1 == count && (url.is_none() || title.contains(&folded))) {
            continue;
        }
        results.push(name);
    }
    results
}

/// JSON text without the spaces outside its strings.
pub fn minify_json(text: &str) -> String {
    JSON_MINIFY.replace_with(text, |groups| match groups[1] {
        Some((start, end)) => text[start..end].to_owned(),
        None => String::new(),
    })
}

/// JSON-LD metadata, over what `metadata` holds.
pub fn extract_meta_json(
    dom: &Dom,
    tree: Node,
    metadata: &mut Document,
    backup_sitename: Option<&str>,
    organizations: bool,
) {
    let page_headlines: HashSet<String> =
        dom.iter_tags(tree, &["h1"]).into_iter().map(|h1| casefold(&trim(&dom.text_content(h1)))).collect();
    for script in LD_SCRIPTS.select(dom, tree) {
        let text = dom.text_or_empty(script);
        if text.is_empty() {
            continue;
        }
        let minified = minify_json(&JSON_WRAPPER.replace_all(text, ""));
        let schema = match parse_lenient_json(&minified) {
            Some(value) => normalize_json_values(value),
            None => {
                let normalized = normalize_json(&minified);
                match parse_lenient_json(&normalized) {
                    Some(value) => value,
                    None => {
                        extract_json_parse_error(&normalized, metadata);
                        continue;
                    }
                }
            }
        };
        extract_json(&schema, metadata, backup_sitename, organizations, &page_headlines);
    }
}

/// A title split before its last separator run: ("Article", "Site").
fn split_title(title: &str) -> Option<(String, String)> {
    let (start, end) = *TITLE_SPLIT.find_all(title).last()?;
    if end == title.len() {
        return None;
    }
    Some((title[..start].to_owned(), title[end..].to_owned()))
}

/// The text of the first element the expressions select that holds 3 to `len_limit` characters;
/// each expression is tried only when the ones before found nothing.
pub fn extract_metainfo(dom: &Dom, results: impl Iterator<Item = Vec<Node>>, len_limit: usize) -> Option<String> {
    for found in results {
        for elem in found {
            let content = trim(&dom.itertext(elem).join(" "));
            let length = char_len(&content);
            if !content.is_empty() && 2 < length && length < len_limit {
                return Some(content);
            }
        }
    }
    None
}

/// The `<title>` element's text and, when it splits, its two parts.
fn examine_title_element(dom: &Dom, tree: Node) -> (String, Option<String>, Option<String>) {
    let title_element = dom
        .iter_tags(tree, &["head"])
        .into_iter()
        .find_map(|head| dom.descendants(head).into_iter().find(|elem| dom.is(*elem, "title")));
    if let Some(element) = title_element {
        let title = trim(&dom.text_content(element));
        if let Some((first, second)) = split_title(&title) {
            return (title, Some(first), Some(second));
        }
        return (title, None, None);
    }
    (String::new(), None, None)
}

/// The document's title from the page: a lone h1, the title expressions, the `<title>` element,
/// then the first h1 or h2.
pub fn extract_title(dom: &mut Dom, tree: Node) -> Option<String> {
    let h1s: Vec<Node> = dom.descendants(tree).into_iter().filter(|elem| dom.is(*elem, "h1")).collect();
    if h1s.len() == 1 {
        let title = block_text(dom, h1s[0]);
        if !title.is_empty() {
            return Some(title);
        }
    }
    if let Some(title) = extract_metainfo(dom, TITLE_XPATHS.iter().map(|expression| expression.select(dom, tree)), 200)
    {
        return Some(title);
    }
    let (mut title, first, second) = examine_title_element(dom, tree);
    for candidate in [first, second, Some(title.clone())].into_iter().flatten() {
        if !candidate.is_empty() && !candidate.contains('.') {
            return Some(candidate);
        }
    }
    for h1 in h1s {
        let text = block_text(dom, h1);
        if !text.is_empty() {
            return Some(text);
        }
    }
    if let Some(h2) = dom.descendants(tree).into_iter().find(|elem| dom.is(*elem, "h2")) {
        title = block_text(dom, h2);
    }
    Some(title).filter(|title| !title.is_empty())
}

/// What a byline is not read from.
fn byline_discards(dom: &Dom, tree: Node) -> HashSet<Node> {
    AUTHOR_DISCARD_XPATHS.iter().flat_map(|expression| expression(dom, tree)).collect()
}

/// The authors the page's byline markup names.
fn extract_author(dom: &mut Dom, tree: Node, discarded: &HashSet<Node>) -> Option<String> {
    let copy = dom.deep_copy(tree);
    let pairs: Vec<(Node, Node)> = dom.iter(tree).into_iter().zip(dom.iter(copy)).collect();
    for (original, twin) in pairs {
        if discarded.contains(&original) {
            dom.drop_tree(twin);
        }
    }
    let author = extract_metainfo(dom, AUTHOR_XPATHS.iter().map(|expression| expression(dom, copy)), 120)?;
    normalize_authors(None, &author)
}

static STORY_BY_LINE: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(
        r"^(?:by|written by|words by|story by|words and pictures by|reported by|report by)\s*:?\s+(?=\S)",
    )
});
static STORY_DATELINE: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\b(?:19|20)\d{2}\b|\b\d{1,2}:\d{2}\b"));
static STORY_DATELINE_START: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"^(?:\d|[^\W\d_]+\.?,?\s+\d{1,2}(?:st|nd|rd|th)?\b(?![.:/]\d))"));
static STORY_SENTENCE_END: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("[.!?…][\"'’”)]?$"));
const STORY_SENTENCE_WORDS: usize = 15;
const STORY_CREDIT_LINES: usize = 12;
static NAME_WORD: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::whole(r"[^\W\d_][^\W\d_'’.\-]*(?:['’.\-][^\W\d_]*)*\.?", false));
static NAMES_JOIN: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\s+(?:and|&)\s+|,\s+"));
const INLINE_TAGS: &[&str] = &[
    "a", "abbr", "b", "bdi", "bdo", "cite", "data", "del", "em", "font", "i", "img", "ins", "label", "mark", "q", "s",
    "small", "span", "strong", "sub", "sup", "time", "u", "wbr",
];
const STORY_SKIP_TAGS: &[&str] = &[
    "button",
    "figcaption",
    "figure",
    "form",
    "head",
    "iframe",
    "input",
    "link",
    "meta",
    "nav",
    "noscript",
    "option",
    "script",
    "select",
    "style",
    "svg",
    "template",
    "textarea",
    "title",
];
const HEADING_TAGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];

fn normalize_space(text: &str) -> String {
    trim(&text.replace('\u{a0}', " "))
}

fn is_story_sentence(line: &str) -> bool {
    STORY_SENTENCE_END.is_match(line) || line.split_whitespace().count() >= STORY_SENTENCE_WORDS
}

fn is_dateline(line: &str) -> bool {
    STORY_DATELINE_START.is_match(line)
        && STORY_DATELINE.is_match(line)
        && line.split_whitespace().count() <= 8
        && !is_story_sentence(line)
}

fn is_full_name(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    (2..=5).contains(&words.len())
        && words.iter().all(|word| {
            NAME_PARTICLES.contains(&casefold(word).as_str())
                || (NAME_WORD.is_match(word) && word.chars().next().is_some_and(char::is_uppercase))
        })
}

/// One line of a block: its text pieces and the names its links give.
type Line = (Vec<String>, Vec<String>);

fn line_parts(dom: &Dom, elem: Node, discarded: &HashSet<Node>, lines: &mut Vec<Line>) {
    for child in dom.children(elem).to_vec() {
        let tag = dom.tag(child);
        let tail = dom.tail_or_empty(child).to_owned();
        if discarded.contains(&child) {
            lines.last_mut().expect("a line").0.push(tail);
        } else if tag == "br" {
            lines.push((vec![tail], Vec::new()));
        } else if INLINE_TAGS.contains(&tag) {
            if tag == "a" {
                let link = if dom.get(child, "href").unwrap_or("#").contains('#') {
                    String::new()
                } else {
                    normalize_space(&dom.text_content(child))
                };
                lines.last_mut().expect("a line").1.push(link);
            }
            lines.last_mut().expect("a line").0.push(format!(" {}", dom.text_or_empty(child)));
            line_parts(dom, child, discarded, lines);
            lines.last_mut().expect("a line").0.push(format!(" {tail}"));
        } else {
            lines.push((vec![tail], Vec::new()));
        }
    }
}

/// The text lines after the headline: tag, block number, text, linked names, any links at all.
type StoryLine = (String, usize, String, Vec<String>, bool);

fn story_lines(dom: &Dom, tree: Node, headline: Node, discarded: &HashSet<Node>) -> Vec<StoryLine> {
    let mut result: Vec<StoryLine> = Vec::new();
    let (mut started, mut block) = (false, 0);
    for elem in dom.iter(tree) {
        if elem == headline {
            started = true;
            continue;
        }
        let tag = dom.tag(elem);
        if !started || INLINE_TAGS.contains(&tag) || STORY_SKIP_TAGS.contains(&tag) {
            continue;
        }
        if discarded.contains(&elem)
            || dom.ancestors(elem).into_iter().any(|parent| {
                parent == headline || discarded.contains(&parent) || STORY_SKIP_TAGS.contains(&dom.tag(parent))
            })
        {
            continue;
        }
        let mut lines: Vec<Line> = vec![(vec![dom.text_or_empty(elem).to_owned()], Vec::new())];
        line_parts(dom, elem, discarded, &mut lines);
        block += 1;
        for (parts, links) in lines {
            let text = normalize_space(&parts.concat());
            if !text.is_empty() {
                let any = !links.is_empty();
                result.push((
                    tag.to_owned(),
                    block,
                    text,
                    links.into_iter().filter(|link| !link.is_empty()).collect(),
                    any,
                ));
            }
        }
        if result.len() >= STORY_CREDIT_LINES {
            break;
        }
    }
    result.truncate(STORY_CREDIT_LINES);
    result
}

/// The names a story's own credit gives, between its headline and its first sentence.
fn extract_story_credit(
    dom: &Dom,
    tree: Node,
    title: Option<&str>,
    discarded: Option<&HashSet<Node>>,
) -> Option<String> {
    let title = title.filter(|title| !title.is_empty())?;
    let wanted = casefold(&normalize_space(title));
    let headings = dom.iter_tags(tree, &["h1", "h2"]);
    if !headings.iter().any(|elem| casefold(&normalize_space(&dom.text_content(*elem))) == wanted) {
        return None;
    }
    let owned;
    let discarded = match discarded {
        Some(discarded) => discarded,
        None => {
            owned = byline_discards(dom, tree);
            &owned
        }
    };
    let headline = headings
        .into_iter()
        .find(|elem| casefold(&normalize_space(&dom.text_content(*elem))) == wanted && !discarded.contains(elem))?;
    let lines = story_lines(dom, tree, headline, discarded);
    for (index, (tag, block, line, links, linked)) in lines.iter().enumerate() {
        if is_story_sentence(line) {
            return None;
        }
        if HEADING_TAGS.contains(&tag.as_str()) || casefold(line) == wanted {
            continue;
        }
        if let Some((_, end)) = STORY_BY_LINE.find(line).filter(|(start, _)| *start == 0) {
            let names: Vec<String> = if *linked {
                links.clone()
            } else {
                NAMES_JOIN.split(&line[end..]).into_iter().filter(|part| !part.is_empty()).map(str::to_owned).collect()
            };
            if !names.is_empty() && names.iter().all(|name| is_full_name(name)) {
                return Some(if *linked { links.join("; ") } else { line[end..].to_owned() });
            }
            continue;
        }
        if let Some((_, next_block, next_line, _, _)) = lines.get(index + 1)
            && next_block == block
            && is_full_name(line)
            && is_dateline(next_line)
        {
            return Some(line.clone());
        }
    }
    None
}

static LETTERS: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[^\W\d_]+"));

/// Whether a credit holds every word of the names.
fn holds_names(credit: &str, names: &str) -> bool {
    let held: HashSet<String> =
        LETTERS.find_all(credit).into_iter().map(|(start, end)| casefold(&credit[start..end])).collect();
    LETTERS.find_all(names).into_iter().all(|(start, end)| held.contains(&casefold(&names[start..end])))
}

/// The page's own URL: its canonical link, `<base>`, or x-default alternate, normalized; else
/// `default_url`. A path alone takes the scheme and host of the first OpenGraph or Twitter tag.
pub fn extract_url(dom: &Dom, tree: Node, default_url: Option<&str>) -> Option<String> {
    let in_head: Vec<Node> =
        dom.iter_tags(tree, &["head"]).into_iter().flat_map(|head| dom.descendants(head)).collect();
    let selectors: [&dyn Fn(Node) -> bool; 3] = [
        &|elem| dom.is(elem, "link") && dom.get(elem, "rel") == Some("canonical"),
        &|elem| dom.is(elem, "base"),
        &|elem| {
            dom.is(elem, "link")
                && dom.get(elem, "rel") == Some("alternate")
                && dom.get(elem, "hreflang") == Some("x-default")
        },
    ];
    let mut url: Option<String> = None;
    for selector in selectors {
        url = in_head
            .iter()
            .copied()
            .find(|elem| selector(*elem))
            .and_then(|elem| dom.get(elem, "href"))
            .map(str::to_owned);
        if url.as_deref().is_some_and(|url| !url.is_empty()) {
            break;
        }
    }
    let mut url = url.filter(|url| !url.is_empty());
    if let Some(found) = url.clone() {
        if found.starts_with("//") {
            url = Some(format!("https:{found}"));
        } else if found.starts_with('/') {
            for meta in in_head.iter().copied().filter(|elem| dom.is(*elem, "meta")) {
                let Some(content) = dom.get(meta, "content") else { continue };
                let kind = dom
                    .get(meta, "name")
                    .filter(|name| !name.is_empty())
                    .or_else(|| dom.get(meta, "property"))
                    .unwrap_or("");
                if kind.starts_with("og:") || kind.starts_with("twitter:") {
                    let base = urls::base_url(content);
                    if !base.is_empty() {
                        url = Some(format!("{base}{found}"));
                        break;
                    }
                }
            }
        }
    }
    url.and_then(|url| urls::validate(&url))
        .and_then(|parts| normalized(&parts, false, None, true).ok())
        .map(|(url, ..)| url)
        .or_else(|| default_url.map(str::to_owned))
}

/// A value as the document keeps it: at most 10,000 characters, entities decoded (not in URLs),
/// the characters that do not print out, spaces trimmed.
pub(crate) fn trim_value(slot: &str, value: &str) -> Option<String> {
    let mut value = value.to_owned();
    if char_len(&value) > 10_000 {
        value = format!("{}…", value.chars().take(9_999).collect::<String>());
    }
    if !matches!(slot, "url" | "image" | "hostname") {
        value = unescape_html(&value);
    }
    line_processing(&value, false, false)
}

/// The texts a field value holds as JSON-LD gives it (one value or a list of them; objects and
/// other values hold none), each trimmed as the document keeps it, the empty ones left out, each
/// once.
fn value_texts(slot: &str, value: &Value) -> Vec<String> {
    let items: Vec<&Value> = match value {
        Value::Null => Vec::new(),
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let mut texts: Vec<String> = Vec::new();
    for text in items.into_iter().filter_map(Value::as_str).filter_map(|text| trim_value(slot, text)) {
        if !text.is_empty() && !texts.contains(&text) {
            texts.push(text);
        }
    }
    texts
}

/// The first text of a field value as JSON-LD gives it (see [`value_texts`]).
pub fn first_value_text(slot: &str, value: &Value) -> Option<String> {
    value_texts(slot, value).into_iter().next()
}

/// A document from field values as JSON-LD gives them, cleaned and trimmed: a text field keeps its
/// first text, a list of authors its names normalized and joined, categories and tags their texts
/// once each regardless of case. Fields the document does not have are left out.
pub fn document_from_values(fields: &serde_json::Map<String, Value>) -> Document {
    let mut document = Document::default();
    for (slot, value) in fields {
        let texts = value_texts(slot, value);
        let list = match slot.as_str() {
            "categories" => Some(&mut document.categories),
            "tags" => Some(&mut document.tags),
            _ => None,
        };
        if let Some(list) = list {
            let mut seen = HashSet::new();
            *list = texts.into_iter().filter(|text| seen.insert(casefold(text))).collect();
            continue;
        }
        let text = if slot == "author" && value.is_array() {
            texts.iter().fold(None, |authors: Option<String>, name| normalize_authors(authors.as_deref(), name))
        } else {
            texts.into_iter().next()
        };
        let field = match slot.as_str() {
            "title" => &mut document.title,
            "author" => &mut document.author,
            "url" => &mut document.url,
            "hostname" => &mut document.hostname,
            "description" => &mut document.description,
            "sitename" => &mut document.sitename,
            "date" => &mut document.date,
            "fingerprint" => &mut document.fingerprint,
            "id" => &mut document.id,
            "license" => &mut document.license,
            "language" => &mut document.language,
            "image" => &mut document.image,
            "pagetype" => &mut document.pagetype,
            "raw_text" => &mut document.raw_text,
            "text" => &mut document.text,
            "comments" => &mut document.comments,
            "filedate" => &mut document.filedate,
            _ => continue,
        };
        *field = text;
    }
    document
}

fn clean_and_trim(metadata: &mut Document) {
    for (slot, field) in [
        ("title", &mut metadata.title),
        ("author", &mut metadata.author),
        ("url", &mut metadata.url),
        ("hostname", &mut metadata.hostname),
        ("date", &mut metadata.date),
        ("filedate", &mut metadata.filedate),
        ("description", &mut metadata.description),
        ("sitename", &mut metadata.sitename),
        ("image", &mut metadata.image),
        ("pagetype", &mut metadata.pagetype),
    ] {
        *field = field.as_deref().and_then(|value| trim_value(slot, value)).filter(|value| !value.is_empty());
    }
    metadata.language =
        metadata.language.as_deref().and_then(|value| trim_value("language", value)).filter(|value| !value.is_empty());
    metadata.license =
        metadata.license.as_deref().and_then(|value| trim_value("license", value)).filter(|value| !value.is_empty());
    for (slot, list) in [("categories", &mut metadata.categories), ("tags", &mut metadata.tags)] {
        // regardless of case, the first spelling stays
        let mut seen = HashSet::new();
        *list = list
            .iter()
            .filter_map(|value| trim_value(slot, value))
            .filter(|value| !value.is_empty() && seen.insert(casefold(value)))
            .collect();
    }
}

static TITLE_AFTER_HEADLINE: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"^\s*(?:[|–—•·~»›«‹-]|\s:)(?:\s+|$)"));
static TITLE_BEFORE_HEADLINE: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"(?:\s[|–—•·~:»›/-]|:)\s*$"));
static HEADLINE_CONTENT: LazyLock<XPath> = LazyLock::new(|| XPath::compiled("//@itemprop[.=\"headline\"]/../@content"));

fn fold_typography(text: &str) -> String {
    text.chars()
        .filter(|ch| *ch != '\u{ad}')
        .map(|ch| match ch {
            '„' | '“' | '”' | '«' | '»' => '"',
            '‘' | '’' | '‚' => '\'',
            '–' | '—' => '-',
            other => other,
        })
        .collect()
}

/// The page's own headline, when the title holds it whole with more around it.
fn title_from_headline(dom: &mut Dom, title: &str, tree: Node, sitename: Option<&str>) -> String {
    let normalized = trim(&unescape_html(title));
    let site = NON_WORD.replace_all(&sitename.unwrap_or("").to_lowercase(), "").into_owned();
    let mut candidates: Vec<String> = dom.iter_tags(tree, &["h1"]).into_iter().map(|h1| block_text(dom, h1)).collect();
    candidates.extend(HEADLINE_CONTENT.strings(dom, tree));
    let mut headlines: Vec<String> = candidates
        .into_iter()
        .map(|candidate| trim(&candidate))
        .filter(|headline| char_len(headline) >= 10 && NON_WORD.replace_all(&headline.to_lowercase(), "") != site)
        .collect::<HashSet<String>>()
        .into_iter()
        .collect();
    headlines.sort_by(|a, b| char_len(b).cmp(&char_len(a)).then_with(|| a.cmp(b)));
    if headlines.is_empty() || headlines.contains(&normalized) {
        return title.to_owned();
    }
    let folded = fold_typography(&normalized);
    for headline in &headlines {
        let after = normalized.strip_prefix(headline.as_str()).is_some_and(|rest| TITLE_AFTER_HEADLINE.is_match(rest));
        let before = normalized
            .strip_suffix(headline.as_str())
            .is_some_and(|rest| TITLE_BEFORE_HEADLINE.is_match(rest) && char_len(rest.trim()) < char_len(headline));
        if after || before || fold_typography(headline) == folded {
            return headline.clone();
        }
    }
    title.to_owned()
}

/// Whether a squashed title segment names the site.
fn names_site(name: &str, segment: &str, max_extra: usize) -> bool {
    let name = NON_WORD.replace_all(&name.to_lowercase(), "").into_owned();
    if name.is_empty() || segment.is_empty() {
        return false;
    }
    let (name_len, segment_len) = (char_len(&name), char_len(segment));
    segment == name
        || (name_len > 3
            && ((segment_len > 3 && name.contains(segment))
                || (segment.contains(&name) && segment_len - name_len <= max_extra)))
}

/// Remove the last title segment if it names the site: "Article | Site".
fn strip_site_suffix(title: &str, sitename: Option<&str>, hostname: Option<&str>) -> String {
    let Some((first, second)) = split_title(title) else { return title.to_owned() };
    let last = NON_WORD.replace_all(&second.to_lowercase(), "").into_owned();
    let host = hostname.unwrap_or("").to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let first_label = host.split('.').next().unwrap_or("");
    let registered = urls::extract_domain(&format!("http://{host}")).unwrap_or_default();
    let labels = [
        if GENERIC_HOST_LABELS.contains(&first_label) { String::new() } else { first_label.to_owned() },
        registered.split('.').next().unwrap_or("").to_owned(),
    ];
    if names_site(sitename.unwrap_or(""), &last, 4)
        || labels.iter().any(|label| names_site(label, &last, char_len(&last)))
    {
        return first;
    }
    title.to_owned()
}

static TITLE_SEGMENT_SEPARATOR: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\s[|–—•·-]\s+"));
static SITENAME_LEGAL_FORM: LazyLock<Pattern> = LazyLock::new(|| {
    let mut forms = AUTHOR_LEGAL_FORMS.to_vec();
    forms.sort_unstable();
    Pattern::compiled_i(&format!(r"(?:[\s,]+(?:{})\.?)+$", forms.join("|")))
});
static LEADING_THE: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"^the\s+"));
static NOT_ALNUM: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("[^0-9a-z]+"));

fn site_key(value: &str) -> String {
    let value = casefold(&LEADING_THE.replace_all(value.trim(), ""));
    NOT_ALNUM.replace_all(&value, "").into_owned()
}

/// Remove a last title segment that starts with the site's name and goes on ("| CNN Politics").
fn strip_site_section(title: &str, sitename: Option<&str>, hostname: Option<&str>) -> String {
    let mut owners = vec![site_key(&SITENAME_LEGAL_FORM.replace_all(sitename.unwrap_or(""), ""))];
    if let Some(hostname) = hostname {
        let host = hostname.strip_prefix("www.").unwrap_or(hostname);
        owners.push(site_key(host.split('.').next().unwrap_or("")));
        owners.push(site_key(host));
    }
    owners.retain(|owner| char_len(owner) >= 3);
    let stripped = title.trim();
    for (start, end) in TITLE_SEGMENT_SEPARATOR.find_all(stripped) {
        let (head, rest) = (&stripped[..start], &stripped[end..]);
        if char_len(head) < 10 || !(3..=40).contains(&char_len(rest)) || rest.contains(['|', '–', '—', '•', '·'])
        {
            continue;
        }
        let rest_key = site_key(rest);
        if owners.iter().any(|owner| rest_key.starts_with(owner.as_str())) {
            return head.trim().to_owned();
        }
    }
    title.to_owned()
}

const QUOTE_CHARS: &[char] = &['"', '“', '”'];

/// The `<title>` when a meta title stops where the headline opens a quotation.
fn restore_quote_truncated_title(dom: &Dom, tree: Node, title: &str) -> String {
    let head = trim(title);
    for element in dom
        .iter_tags(tree, &["head"])
        .into_iter()
        .flat_map(|h| dom.children(h).to_vec())
        .filter(|e| dom.is(*e, "title"))
    {
        let full = trim(&dom.text_content(element));
        if char_len(&head) >= 10
            && let Some(rest) = full.strip_prefix(head.as_str())
            && rest.trim_start().starts_with(QUOTE_CHARS)
        {
            return full;
        }
    }
    title.to_owned()
}

/// The authors not on the blacklist (compared without case), or None.
pub fn check_authors(authors: &str, blacklist: &HashSet<String>) -> Option<String> {
    let blacklist: HashSet<String> = blacklist.iter().map(|name| name.to_lowercase()).collect();
    let kept: Vec<&str> =
        authors.split(';').map(str::trim).filter(|author| !blacklist.contains(&author.to_lowercase())).collect();
    if kept.is_empty() {
        return None;
    }
    Some(kept.join("; ").trim_matches(|ch| ch == ';' || ch == ' ').to_owned())
}

/// What the metadata extraction is told.
#[derive(Clone, Debug)]
pub struct MetadataOptions {
    /// The page's URL, when the page names none of its own.
    pub default_url: Option<String>,
    /// How the date is found.
    pub date_params: DateParams,
    /// Authors to leave out, compared without case.
    pub author_blacklist: HashSet<String>,
}

impl Default for MetadataOptions {
    fn default() -> MetadataOptions {
        MetadataOptions { default_url: None, date_params: DateParams::new(true), author_blacklist: HashSet::new() }
    }
}

/// The page's metadata (an empty document for no HTML).
pub fn extract_metadata(html: impl AsRef<[u8]>, options: &MetadataOptions) -> Document {
    let mut dom = Dom::new();
    match load_html(&mut dom, &decode_file(html.as_ref(), None)) {
        Some(tree) => extract_metadata_tree(
            &mut dom,
            tree,
            options.default_url.as_deref(),
            &options.date_params,
            &options.author_blacklist,
        ),
        None => Document::default(),
    }
}

/// The metadata of a loaded page; the authors on `author_blacklist` left out.
pub fn extract_metadata_tree(
    dom: &mut Dom,
    tree: Node,
    default_url: Option<&str>,
    date_params: &DateParams,
    author_blacklist: &HashSet<String>,
) -> Document {
    let blacklisted = |authors: Option<String>| match authors {
        Some(authors) if !author_blacklist.is_empty() => check_authors(&authors, author_blacklist),
        other => other,
    };
    let (mut metadata, backup_sitename) = examine_meta(dom, tree);
    if metadata.url.is_none() {
        metadata.url = extract_url(dom, tree, default_url);
    }
    // the declared language; JSON-LD comes next
    metadata.language = extract_language(dom, tree);
    // tag links come before JSON-LD keywords, the last resort
    if metadata.tags.is_empty() {
        metadata.tags = extract_catstags(dom, "tag", tree);
    }
    if metadata.author.as_deref().is_some_and(|author| !author.contains(' ')) {
        metadata.author = None;
    }
    extract_meta_json(dom, tree, &mut metadata, backup_sitename.as_deref(), false);
    if metadata.sitename.as_deref().is_none_or(str::is_empty) {
        metadata.sitename = backup_sitename.clone();
    }
    if metadata.title.as_deref().is_none_or(str::is_empty) {
        metadata.title = extract_title(dom, tree);
    }
    metadata.author = blacklisted(metadata.author.take().filter(|author| !author.is_empty()));
    let mut byline_author = None;
    let mut discarded = None;
    if metadata.author.as_deref().is_none_or(str::is_empty) {
        let found = byline_discards(dom, tree);
        byline_author = blacklisted(extract_author(dom, tree, &found));
        discarded = Some(found);
        metadata.author = byline_author.clone();
    }
    if byline_author.is_none()
        && let Some(credit) = extract_story_credit(dom, tree, metadata.title.as_deref(), discarded.as_ref())
    {
        let names = normalize_authors(None, &credit);
        let credit = blacklisted(names.filter(|names| holds_names(names, &credit.replace(" and ", " "))));
        if let Some(credit) = credit {
            let keeps_author = metadata.author.as_deref().is_some_and(|author| {
                !author.is_empty() && (holds_names(author, &credit) || holds_names(&credit, author))
            });
            if !keeps_author {
                metadata.author = Some(credit);
            }
        }
    }
    if metadata.author.as_deref().is_none_or(str::is_empty) {
        let mut organizations = Document { url: metadata.url.clone(), ..Document::default() };
        extract_meta_json(dom, tree, &mut organizations, None, true);
        metadata.author = organizations.author;
    }
    metadata.author = blacklisted(metadata.author.take().filter(|author| !author.is_empty()));
    if metadata.url.is_none() {
        metadata.url = extract_url(dom, tree, default_url);
    }
    if let Some(url) = &metadata.url {
        metadata.hostname = urls::extract_domain(url);
    }
    // today unless the caller gave a day, looked up at each extraction; a date alone covers its
    // whole day, as htmldate's own default does
    let max_date = date_params.max_date.clone().unwrap_or_else(crate::utils::today);
    let search = DateParams {
        max_date: Some(end_of_iso_day(&max_date).map_or_else(|| max_date.clone(), |end| end.isoformat())),
        ..date_params.clone()
    };
    metadata.date = find_date(dom, tree, &search, metadata.url.as_deref());
    if metadata.sitename.as_deref().is_some_and(|name| {
        let lowered = name.to_lowercase();
        lowered.starts_with("http://") || lowered.starts_with("https://") || lowered.starts_with("www.")
    }) {
        metadata.sitename = None;
    }
    if metadata.sitename.as_deref().is_none_or(str::is_empty) {
        let (_, first, second) = examine_title_element(dom, tree);
        metadata.sitename =
            [first, second].into_iter().flatten().find(|part| !part.is_empty() && HOSTNAME.is_match(part));
    }
    if let Some(sitename) = metadata.sitename.clone().filter(|name| !name.is_empty()) {
        let mut sitename = sitename.trim_start_matches('@').to_owned();
        if !sitename.contains('.') && is_lower(&sitename) {
            sitename = title_case(&sitename);
        }
        metadata.sitename = Some(sitename);
    } else if let Some(url) = &metadata.url
        && let Some(groups) = META_URL.captures(url)
        && let Some((start, end)) = groups[1]
    {
        metadata.sitename = Some(url[start..end].to_owned());
    }
    // categories, the JSON-LD breadcrumbs last
    if metadata.categories.is_empty() {
        metadata.categories = extract_catstags(dom, "category", tree);
        if metadata.categories.is_empty() {
            metadata.categories = extract_breadcrumbs(dom, tree, &metadata);
        }
    }
    metadata.license = extract_license(dom, tree);
    metadata.filedate = Some(max_date);
    clean_and_trim(&mut metadata);
    if let Some(title) = metadata.title.clone() {
        let title = restore_quote_truncated_title(dom, tree, &title);
        let headline = title_from_headline(dom, &title, tree, metadata.sitename.as_deref());
        metadata.title = Some(if headline != title {
            headline
        } else {
            let stripped = strip_site_suffix(&title, metadata.sitename.as_deref(), metadata.hostname.as_deref());
            strip_site_section(&stripped, metadata.sitename.as_deref(), metadata.hostname.as_deref())
        });
    }
    if let (Some(image), Some(url)) = (metadata.image.clone(), metadata.url.clone())
        && !image.starts_with("http://")
        && !image.starts_with("https://")
        && !image.split('/').next().unwrap_or("").trim_matches('.').contains('.')
    {
        metadata.image = Some(urls::join(&url, &image));
    }
    metadata
}

#[cfg(test)]
mod tests;
