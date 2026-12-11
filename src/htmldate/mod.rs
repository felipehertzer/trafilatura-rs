//! The page's date, as htmldate 1.11.0 finds it: the URL, the head's meta elements, JSON-LD,
//! `abbr` and `time` elements, the elements whose class or ID speaks of a date, then patterns in
//! the page's markup and text.
//!
//! Its multilingual fallback ("22 de abril de 2022", "15 августа 2016") is dateparser's
//! (`crate::dateparser`). Not ported: dateutil's reading of texts that start with a year but are
//! not ISO 8601, which changed no date on 9,043 measured pages (the patterns that follow find the
//! same day).

mod extractors;
mod stamp;
mod timestamps;
mod validators;

use std::collections::HashSet;
use std::sync::LazyLock;

use extractors::{
    DAY_RE, MAX_SEGMENT_LEN, MONTH_RE, TIME_TZ_RE, YEAR_RE, YMD_PATTERN, extract_url_date, group, head,
    idiosyncrasies_search, img_search, json_search, pattern_search, regex_parse, trim_text, try_date, try_date_expr,
};
pub use stamp::{Stamp, read_iso};
use validators::{
    check_extracted_reference, correct_year, filter_ymd_candidate, in_range, is_valid_ymd, plausible_year_filter,
    update_reference, validate_and_convert,
};

use crate::pattern::Pattern;
use crate::settings::DateParams;
use crate::tree::{Dom, Node};
use crate::xpath::XPath;

/// The default output format.
const DEFAULT_FORMAT: &str = "%Y-%m-%d";
/// Texts this long or shorter (in characters) hold no date.
const MIN_SEGMENT_LEN: usize = 6;
/// More candidates than this: the page is a list, not one dated document.
const MAX_POSSIBLE_CANDIDATES: usize = 1000;

/// Removed before the page's text is searched.
const CLEANING_LIST: [&str; 18] = [
    "applet", "audio", "canvas", "datalist", "embed", "frame", "frameset", "iframe", "label", "map", "math",
    "noframes", "object", "picture", "rdf", "svg", "track", "video",
];
/// The elements whose text the quick search reads.
const FAST_TAGS: [&str; 9] = ["div", "h2", "h3", "h4", "li", "p", "span", "time", "ul"];
/// Elements read whatever their class or ID.
const ALWAYS_TAGS: [&str; 2] = ["footer", "small"];

/// A match: the text it was found in and its groups' byte ranges.
type Found = (String, Vec<Option<(usize, usize)>>);

/// What the search is told.
pub(crate) struct Settings {
    extensive: bool,
    max: Stamp,
    min: Stamp,
    original: bool,
    format: String,
}

static DATE_ATTRIBUTES: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    HashSet::from([
        "analyticsattributes.articledate",
        "article.created",
        "article_date_original",
        "article:post_date",
        "article.published",
        "article:published",
        "article:published_date",
        "article:published_time",
        "article:publicationdate",
        "bt:pubdate",
        "citation_date",
        "citation_publication_date",
        "content_create_date",
        "created",
        "cxenseparse:recs:publishtime",
        "date",
        "date_created",
        "date_published",
        "datecreated",
        "dateposted",
        "datepublished",
        "dc.date",
        "dc.created",
        "dc.date.created",
        "dc.date.issued",
        "dc.date.publication",
        "dcsext.articlefirstpublished",
        "dcterms.created",
        "dcterms.date",
        "dcterms.issued",
        "dc:created",
        "dc:date",
        "displaydate",
        "doc_date",
        "field-name-post-date",
        "gentime",
        "mediator_published_time",
        "meta",
        "og:article:published",
        "og:article:published_time",
        "og:datepublished",
        "og:pubdate",
        "og:publish_date",
        "og:published_time",
        "og:question:published_time",
        "og:regdate",
        "originalpublicationdate",
        "parsely-pub-date",
        "pdate",
        "ptime",
        "pubdate",
        "publishdate",
        "publish_date",
        "publish_time",
        "publish-date",
        "published-date",
        "published_date",
        "published_time",
        "publisheddate",
        "publication_date",
        "rbpubdate",
        "release_date",
        "rnews:datepublished",
        "sailthru.date",
        "shareaholic:article_published_time",
        "timestamp",
        "twt-published-at",
        "video:release_date",
        "vr:published_time",
    ])
});
const NAME_MODIFIED: [&str; 6] = ["lastdate", "lastmod", "lastmodified", "last-modified", "modified", "utime"];
const PROPERTY_MODIFIED: [&str; 17] = [
    "article:modified",
    "article:modified_date",
    "article:modified_time",
    "article:post_modified",
    "bt:moddate",
    "datemodified",
    "dc.modified",
    "dcterms.modified",
    "lastmodified",
    "modified_time",
    "modificationdate",
    "og:article:modified_time",
    "og:modified_time",
    "og:updated_time",
    "release_date",
    "revision_date",
    "updated_time",
];
const ITEMPROP_ATTRS_ORIGINAL: [&str; 3] = ["datecreated", "datepublished", "pubyear"];
const ITEMPROP_ATTRS_MODIFIED: [&str; 2] = ["datemodified", "dateupdate"];
const CLASS_ATTRS: [&str; 3] = ["date-published", "published", "time published"];

fn compiled(source: String) -> Pattern {
    Pattern::compiled(&source)
}

static TIMESTAMP_PATTERN: LazyLock<Pattern> =
    LazyLock::new(|| compiled(format!("({YEAR_RE}-{MONTH_RE}-{DAY_RE})({TIME_TZ_RE})")));
/// The same with the time optional: the quick search's last resort.
static TIMESTAMP_LOOSE_PATTERN: LazyLock<Pattern> =
    LazyLock::new(|| compiled(format!("({YEAR_RE}-{MONTH_RE}-{DAY_RE})({TIME_TZ_RE})?")));
static THREE_COMP_REGEX_A: LazyLock<Pattern> =
    LazyLock::new(|| compiled(format!("^({DAY_RE})[/.-]({MONTH_RE})[/.-]({YEAR_RE})")));
static THREE_COMP_REGEX_B: LazyLock<Pattern> = LazyLock::new(|| {
    compiled(format!("^(?:({DAY_RE})/({MONTH_RE})/([0-9]{{2}})|({DAY_RE})[.-]({MONTH_RE})[.-]([0-9]{{2}}))"))
});
static TWO_COMP_REGEX: LazyLock<Pattern> = LazyLock::new(|| compiled(format!("^({MONTH_RE})[/.-]({YEAR_RE})")));
static YEAR_PATTERN: LazyLock<Pattern> = LazyLock::new(|| compiled(format!("^[^0-9]?({YEAR_RE})")));
static COPYRIGHT_PATTERN: LazyLock<Pattern> =
    LazyLock::new(|| compiled(format!(r"(?:©|&copy;|Copyright|\(c\))[^0-9]{{0,99}}(?:{YEAR_RE})?-?({YEAR_RE})[^0-9]")));
static THREE_PATTERN: LazyLock<Pattern> = LazyLock::new(|| compiled("/([0-9]{4}/[0-9]{2}/[0-9]{2})[01/]".into()));
static THREE_LOOSE_PATTERN: LazyLock<Pattern> =
    LazyLock::new(|| compiled("[^0-9]([0-9]{4}[/.-][0-9]{2}[/.-][0-9]{2})[^0-9]".into()));
static THREE_LOOSE_CATCH: LazyLock<Pattern> =
    LazyLock::new(|| compiled("([0-9]{4})[/.-]([0-9]{2})[/.-]([0-9]{2})".into()));
static SELECT_YMD_PATTERN: LazyLock<Pattern> =
    LazyLock::new(|| compiled(format!("[^0-9]({DAY_RE}[/.-]{MONTH_RE}[/.-][0-9]{{4}})[^0-9]")));
static SELECT_YMD_YEAR: LazyLock<Pattern> = LazyLock::new(|| compiled(format!("({YEAR_RE})[^0-9]?$")));
static DATESTRINGS_PATTERN: LazyLock<Pattern> = LazyLock::new(|| {
    compiled("([^0-9]19[0-9]{2}[01][0-9][0-3][0-9][^0-9]|[^0-9]20[0-9]{2}[01][0-9][0-3][0-9][^0-9])".into())
});
static DATESTRINGS_CATCH: LazyLock<Pattern> = LazyLock::new(|| compiled(format!("({YEAR_RE})([01][0-9])([0-3][0-9])")));
static SLASHES_PATTERN: LazyLock<Pattern> = LazyLock::new(|| {
    compiled(format!(r"[^0-9]({DAY_RE}/{MONTH_RE}/[0129][0-9]|[0-3][0-9]\.[01][0-9]\.[0129][0-9])[^0-9]"))
});
static SLASHES_YEAR: LazyLock<Pattern> = LazyLock::new(|| compiled("([0-9]{2})$".into()));
/// A year and month only, not the start of a full date (see `YM_PATTERN`).
static YYYYMM_PATTERN: LazyLock<Pattern> =
    LazyLock::new(|| compiled("[^0-9]([12][0-9]{3}[/.-](?:1[0-2]|0[1-9]))(?![/.-][0-9])[^0-9]".into()));
static YYYYMM_CATCH: LazyLock<Pattern> = LazyLock::new(|| compiled(format!("({YEAR_RE})[/.-](1[0-2]|0[1-9])")));
static MMYYYY_PATTERN: LazyLock<Pattern> =
    LazyLock::new(|| compiled(format!("[^0-9](?<![0-9][/.-])({MONTH_RE}[/.-][12][0-9]{{3}})[^0-9]")));
static SIMPLE_PATTERN: LazyLock<Pattern> = LazyLock::new(|| compiled(format!("(?<!w3.org)[^0-9]({YEAR_RE})[^0-9]")));
static ID_CLASS_CUES: LazyLock<Pattern> = LazyLock::new(|| compiled("[Mm]eta|time|publish|footer".into()));
static CLASS_CUES: LazyLock<Pattern> = LazyLock::new(|| {
    compiled(
        "info|post_detail|block-content|byline|subline|posted|submitted|created-post|publication|author|autor|\
         field-content|fa-clock-o|fa-calendar|fecha|parution"
            .into(),
    )
});

/// The page's date in the format the parameters ask for (`%Y-%m-%d` by default), or None. `url`
/// is the page's address; without one, the canonical link's.
pub fn find_date(dom: &mut Dom, tree: Node, params: &DateParams, url: Option<&str>) -> Option<String> {
    let format = params.outputformat.clone().unwrap_or_else(|| DEFAULT_FORMAT.to_owned());
    if format != DEFAULT_FORMAT && !format.contains('%') {
        return None;
    }
    let settings = Settings {
        extensive: params.extensive_search,
        max: params.max_date.as_deref().and_then(read_iso).unwrap_or_else(Stamp::end_of_today),
        min: params
            .min_date
            .as_deref()
            .and_then(read_iso)
            .unwrap_or_else(|| Stamp::date(1995, 1, 1).expect("a valid day")),
        original: params.original_date,
        format,
    };
    let canonical;
    let url = match url {
        Some(url) => Some(url),
        None => {
            canonical = dom
                .descendants(tree)
                .into_iter()
                .find(|element| dom.is(*element, "link") && dom.get(*element, "rel") == Some("canonical"))
                .and_then(|link| dom.get(link, "href").map(str::to_owned));
            canonical.as_deref()
        }
    };
    if params.preserve_timestamp
        && let Some(found) =
            timestamps::extract_timestamp(dom, tree, url, settings.original, &settings.min, &settings.max)
    {
        return Some(found);
    }
    if let Some(found) = extract_url_date(url, &settings) {
        return Some(found);
    }
    if let Some(found) = examine_header(dom, tree, &settings).or_else(|| json_search(dom, tree, &settings)) {
        return Some(found);
    }
    if let Some(found) = examine_abbr_elements(dom, tree, &settings) {
        return Some(found);
    }
    let search_tree = dom.deep_copy(tree);
    clean_html(dom, search_tree, &CLEANING_LIST);
    // the archive.org banner
    for element in dom.descendants(search_tree) {
        if dom.is(element, "div") && matches!(dom.get(element, "id"), Some("wm-ipp-base" | "wm-ipp")) {
            dom.detach(element);
        }
    }
    let candidates = date_candidates(dom, search_tree, settings.extensive);
    let titles: Vec<Node> = dom
        .descendants(search_tree)
        .into_iter()
        .filter(|element| matches!(dom.tag(*element), "title" | "h1"))
        .collect();
    if let Some(found) = examine_elements(dom, &candidates, &settings)
        .or_else(|| examine_elements(dom, &titles, &settings))
        .or_else(|| examine_time_elements(dom, search_tree, &settings))
    {
        return Some(found);
    }
    let htmlstring = serialize(dom, search_tree);
    if let Some(found) = pattern_search(&htmlstring, &TIMESTAMP_PATTERN, &settings)
        .or_else(|| img_search(dom, search_tree, &settings))
        .or_else(|| idiosyncrasies_search(&htmlstring, &settings))
        .or_else(|| examine_elements(dom, &headline_neighbours(dom, search_tree), &settings))
    {
        return Some(found);
    }
    if !settings.extensive {
        // a bare date, from the text only
        clean_html(dom, search_tree, &["script", "style"]);
        let text = dom.itertext(search_tree).join(" ");
        return pattern_search(&text, &TIMESTAMP_LOOSE_PATTERN, &settings);
    }
    let mut reference = None;
    for segment in free_texts(dom, search_tree) {
        let segment = segment.trim_matches(crate::utils::py_isspace);
        let length = segment.chars().count();
        if !(MIN_SEGMENT_LEN < length && length < MAX_SEGMENT_LEN) {
            continue;
        }
        reference = compare_reference(reference, segment, &settings);
    }
    check_extracted_reference(reference, &settings).or_else(|| search_page(&htmlstring, &settings))
}

/// Inline markup: a line's text inside it belongs to the element around it.
const INLINE_TAGS: [&str; 14] =
    ["a", "abbr", "b", "cite", "em", "i", "mark", "small", "span", "strong", "sub", "sup", "time", "u"];

/// The short line right before or after one of the first ten headlines (a dateline, a byline),
/// not script or style text: the element holding the text out of inline markup, measured whole,
/// or the text's own element when that one also holds a headline (a header with the h1 in it).
/// Only the first headlines: `preceding::` and `following::` walk the whole page.
static HEADLINE_NEIGHBOURS: LazyLock<XPath> = LazyLock::new(|| {
    let inline = INLINE_TAGS.iter().map(|tag| format!("self::{tag}")).collect::<Vec<_>>().join(" or ");
    let block = format!("ancestor::*[not({inline})][1]");
    let text = "::text()[normalize-space()][not(ancestor::script or ancestor::style)][1]";
    let short = format!("[string-length(normalize-space()) < {MAX_SEGMENT_LEN}]");
    let lines = [format!("{text}/{block}[not(.//h1)]{short}"), format!("{text}[{block}[.//h1]]/parent::*{short}")];
    let mut paths = Vec::new();
    for axis in ["preceding", "following"] {
        for line in &lines {
            paths.push(format!("(.//h1)[position() <= 10]/{axis}{line}"));
        }
    }
    XPath::compiled(&paths.join("|"))
});

fn headline_neighbours(dom: &Dom, tree: Node) -> Vec<Node> {
    HEADLINE_NEIGHBOURS.select(dom, tree)
}

/// Remove the elements with one of `tags`, their tails kept, in document order. Removing one that
/// holds another one on the list ends the cleaning there: htmldate's walk then goes on inside the
/// removed element, so the ones after it stay.
fn clean_html(dom: &mut Dom, tree: Node, tags: &[&str]) {
    let found = dom.iter_tags(tree, tags);
    for (index, element) in found.iter().enumerate() {
        let holds_next = found.get(index + 1).is_some_and(|next| dom.contains(*element, *next));
        dom.drop_tree(*element);
        if holds_next {
            break;
        }
    }
}

/// The page's markup as HTML (comments are not kept by the parser).
fn serialize(dom: &Dom, tree: Node) -> String {
    const VOID: [&str; 14] = [
        "area", "base", "basefont", "br", "col", "embed", "frame", "hr", "img", "input", "isindex", "link", "meta",
        "param",
    ];
    let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut out = String::new();
    let mut stack = vec![(tree, false)];
    while let Some((current, closing)) = stack.pop() {
        let tag = dom.tag(current);
        let raw = matches!(dom.parent(current).map(|parent| dom.tag(parent)), Some("script" | "style"));
        if closing {
            if !VOID.contains(&tag) {
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            if current != tree
                && let Some(tail) = dom.tail(current)
            {
                out.push_str(&if raw { tail.to_owned() } else { escape(tail) });
            }
            continue;
        }
        out.push('<');
        out.push_str(tag);
        for (name, value) in dom.attrs(current) {
            out.push(' ');
            out.push_str(name);
            out.push_str("=\"");
            out.push_str(&escape(value).replace('"', "&quot;"));
            out.push('"');
        }
        out.push('>');
        if let Some(text) = dom.text(current) {
            out.push_str(&if matches!(tag, "script" | "style") { text.to_owned() } else { escape(text) });
        }
        stack.push((current, true));
        for child in dom.children(current).iter().rev() {
            stack.push((*child, false));
        }
    }
    out
}

/// The texts of the quick-search elements (their own text and their children's tails), in
/// document order.
fn free_texts(dom: &Dom, tree: Node) -> Vec<&str> {
    let reads = |element: Node| element != tree && FAST_TAGS.contains(&dom.tag(element));
    let mut found = Vec::new();
    let mut stack = vec![(tree, false)];
    while let Some((current, leaving)) = stack.pop() {
        if leaving {
            if let Some(parent) = dom.parent(current)
                && reads(parent)
                && let Some(tail) = dom.tail(current)
            {
                found.push(tail);
            }
            continue;
        }
        if reads(current)
            && let Some(text) = dom.text(current)
        {
            found.push(text);
        }
        for child in dom.children(current).iter().rev() {
            stack.push((*child, true));
            stack.push((*child, false));
        }
    }
    found
}

/// Whether the class, ID or itemprop speaks of a date: of the ID and the class, only the first
/// in the markup counts.
fn is_date_candidate(dom: &Dom, element: Node) -> bool {
    let mut first = None;
    let mut itemprop = None;
    for (name, value) in dom.attrs(element) {
        if name == "itemprop" {
            itemprop = Some(value.as_str());
        } else if first.is_none() && (name == "id" || name == "class") {
            first = Some(value.as_str());
        }
    }
    for cue in [first, itemprop].into_iter().flatten() {
        let folded = cue.replace('D', "d");
        if folded.contains("date") || folded.contains("datum") {
            return true;
        }
    }
    let Some(first) = first else { return false };
    if ID_CLASS_CUES.is_match(first) {
        return true;
    }
    if dom.get(element, "class").is_some_and(|class| CLASS_CUES.is_match(class)) {
        return true;
    }
    dom.get(element, "id").is_some_and(|id| id.contains("footer-info-lastmod"))
}

/// The elements that may hold the date.
fn date_candidates(dom: &Dom, tree: Node, extensive: bool) -> Vec<Node> {
    dom.descendants(tree)
        .into_iter()
        .filter(|element| {
            let tag = dom.tag(*element);
            (extensive || FAST_TAGS.contains(&tag) || ALWAYS_TAGS.contains(&tag))
                && (ALWAYS_TAGS.contains(&tag) || is_date_candidate(dom, *element))
        })
        .collect()
}

/// A date in a short text: its words joined, cut to 52 characters and stripped of what follows
/// the last digit.
fn examine_text(text: &str, settings: &Settings) -> Option<String> {
    let text = trim_text(text);
    if text.chars().count() <= MIN_SEGMENT_LEN {
        return None;
    }
    let text = head(&text, MAX_SEGMENT_LEN).trim_end_matches(|ch: char| !ch.is_ascii_digit());
    try_date_expr(Some(text), settings)
}

/// The first date in the elements' texts or titles (none when there are too many elements).
fn examine_elements(dom: &Dom, elements: &[Node], settings: &Settings) -> Option<String> {
    if !(1..=MAX_POSSIBLE_CANDIDATES).contains(&elements.len()) {
        return None;
    }
    elements.iter().find_map(|element| {
        examine_text(&dom.text_content(*element), settings)
            .or_else(|| examine_text(dom.get_or_empty(*element, "title"), settings))
    })
}

/// The date the head's meta elements give.
fn examine_header(dom: &Dom, tree: Node, settings: &Settings) -> Option<String> {
    let mut headerdate = None;
    let mut reserve = None;
    let attempt = |value: Option<&str>| try_date_expr(value, settings);
    for element in dom.descendants(tree) {
        if !dom.is(element, "meta") || (!dom.has(element, "content") && !dom.has(element, "datetime")) {
            continue;
        }
        let content = dom.get(element, "content");
        if dom.has(element, "name") {
            let attribute = dom.get_or_empty(element, "name").to_lowercase();
            if attribute == "og:url" {
                reserve = extract_url_date(content, settings).or(reserve);
            } else if DATE_ATTRIBUTES.contains(attribute.as_str()) {
                headerdate = attempt(content);
            } else if NAME_MODIFIED.contains(&attribute.as_str()) {
                if settings.original {
                    reserve = attempt(content).or(reserve);
                } else {
                    headerdate = attempt(content);
                }
            }
        } else if dom.has(element, "property") {
            let attribute = dom.get_or_empty(element, "property").to_lowercase();
            let is_date = DATE_ATTRIBUTES.contains(attribute.as_str());
            let is_modified = PROPERTY_MODIFIED.contains(&attribute.as_str());
            if (is_date || is_modified)
                && let Some(found) = attempt(content)
            {
                if (settings.original && is_date) || (!settings.original && is_modified) {
                    headerdate = Some(found);
                } else {
                    reserve = Some(found);
                }
            }
        } else if dom.has(element, "itemprop") {
            let attribute = dom.get_or_empty(element, "itemprop").to_lowercase();
            let original = ITEMPROP_ATTRS_ORIGINAL.contains(&attribute.as_str());
            let modified = ITEMPROP_ATTRS_MODIFIED.contains(&attribute.as_str());
            if original || modified {
                let value = dom.get(element, "datetime").filter(|value| !value.is_empty()).or(content);
                if let Some(found) = attempt(value)
                    && (if settings.original { original } else { modified })
                {
                    headerdate = Some(found);
                }
            } else if attribute == "copyrightyear"
                && let Some(content) = content
            {
                let year = format!("{content}-01-01");
                if is_valid_ymd(&year, &settings.min, &settings.max)
                    && let Some(date) = head(&year, 4).parse().ok().and_then(|year| Stamp::date(year, 1, 1))
                {
                    reserve = Some(date.format(&settings.format));
                }
            }
        } else if dom.has(element, "pubdate") {
            if dom.get_or_empty(element, "pubdate").to_lowercase() == "pubdate" {
                headerdate = attempt(content);
            }
        } else if dom.has(element, "http-equiv") {
            let attribute = dom.get_or_empty(element, "http-equiv").to_lowercase();
            if attribute == "date" || attribute == "last-modified" {
                let found = attempt(content);
                // "date" is the original date, "last-modified" the update
                if (attribute == "date") == settings.original {
                    headerdate = found;
                } else {
                    reserve = found.or(reserve);
                }
            }
        }
        if headerdate.is_some() {
            break;
        }
    }
    headerdate.or(reserve)
}

/// The reference date moved by the date a text expresses.
fn compare_reference(reference: Option<Stamp>, expression: &str, settings: &Settings) -> Option<Stamp> {
    match try_date(Some(expression), settings) {
        Some(candidate) => Some(update_reference(reference, candidate, settings.original)),
        None => reference,
    }
}

/// The date in the `abbr` elements: Facebook's `data-utime`, the published titles, their texts.
fn examine_abbr_elements(dom: &Dom, tree: Node, settings: &Settings) -> Option<String> {
    let elements: Vec<Node> = dom.descendants(tree).into_iter().filter(|element| dom.is(*element, "abbr")).collect();
    if !(1..=MAX_POSSIBLE_CANDIDATES).contains(&elements.len()) {
        return None;
    }
    let mut reference = None;
    for element in &elements {
        if let Some(utime) = dom.get(*element, "data-utime") {
            let Some(candidate) = utime.parse().ok().and_then(Stamp::from_timestamp) else { continue };
            reference = Some(update_reference(reference, candidate, settings.original));
        } else if dom.get(*element, "class").is_some_and(|class| CLASS_ATTRS.contains(&class)) {
            if let Some(title) = dom.get(*element, "title") {
                if settings.original {
                    if let Some(found) = try_date_expr(Some(title), settings) {
                        return Some(found);
                    }
                } else {
                    reference = compare_reference(reference, title, settings);
                    if reference.is_some() {
                        break;
                    }
                }
            } else if let Some(text) = dom.text(*element).filter(|text| text.chars().count() > 10) {
                // dates, not times of the day
                reference = compare_reference(reference, text, settings);
            }
        }
    }
    check_extracted_reference(reference, settings).or_else(|| examine_elements(dom, &elements, settings))
}

/// The date in the `time` elements: the newest (oldest for the original date), unless one is
/// marked as the publication (or update) date.
fn examine_time_elements(dom: &Dom, tree: Node, settings: &Settings) -> Option<String> {
    let elements: Vec<Node> = dom.descendants(tree).into_iter().filter(|element| dom.is(*element, "time")).collect();
    if !(1..=MAX_POSSIBLE_CANDIDATES).contains(&elements.len()) {
        return None;
    }
    let mut reference = None;
    for element in elements {
        let datetime = dom.get_or_empty(element, "datetime");
        if datetime.chars().count() > 6 {
            let class = dom.get_or_empty(element, "class");
            let shortcut = if settings.original {
                dom.get(element, "pubdate") == Some("pubdate")
                    || class.starts_with("entry-date")
                    || class.starts_with("entry-time")
            } else {
                class == "updated"
            };
            if shortcut {
                if let Some(found) = try_date_expr(Some(datetime), settings) {
                    return Some(found);
                }
            } else {
                reference = compare_reference(reference, datetime, settings);
            }
        } else if let Some(text) = dom.text(element).filter(|text| text.chars().count() > 6) {
            reference = compare_reference(reference, text, settings);
        }
    }
    check_extracted_reference(reference, settings)
}

/// Year, month and day of a `DD-MM-YYYY` or `DD/MM/YY` match, as `YYYY-MM-DD`.
fn normalize_match(pattern: &Pattern, item: &str) -> Option<String> {
    let groups = pattern.captures(item)?;
    let parts: Vec<String> = groups[1..]
        .iter()
        .flatten()
        .map(|(start, end)| &item[*start..*end])
        .filter(|part| !part.is_empty())
        .map(zfill)
        .collect();
    let [day, month, year] = parts.as_slice() else { return None };
    let year = if year.chars().count() == 2 { correct_year(year.parse().ok()?).to_string() } else { year.clone() };
    Some(format!("{year}-{month}-{day}"))
}

/// A `MM-YYYY` match as the first of the month, `YYYY-MM-01`.
fn normalize_two_comp(item: &str) -> Option<String> {
    let groups = TWO_COMP_REGEX.captures(item)?;
    let month = zfill(group(item, &groups, 1)?);
    Some(format!("{}-{month}-01", group(item, &groups, 2)?))
}

fn zfill(text: &str) -> String {
    format!("{text:0>2}")
}

/// Among the most frequent matches, the likeliest: the older one (newer when the latest date is
/// wanted) unless the other is from another year and more than half as frequent. Returns the
/// `catch` pattern's groups in it.
fn select_candidate(
    occurrences: &[(String, usize)],
    catch: &Pattern,
    year: &Pattern,
    settings: &Settings,
) -> Option<Found> {
    if !(1..=MAX_POSSIBLE_CANDIDATES).contains(&occurrences.len()) {
        return None;
    }
    let caught = |pattern: &str| catch.captures(pattern).map(|groups| (pattern.to_owned(), groups));
    if occurrences.len() == 1 {
        return caught(&occurrences[0].0);
    }
    // the ten most frequent, the first seen first among equals
    let mut firstselect: Vec<&(String, usize)> = occurrences.iter().collect();
    firstselect.sort_by_key(|item| std::cmp::Reverse(item.1));
    firstselect.truncate(10);
    let mut bestones: Vec<&(String, usize)> = firstselect;
    bestones.sort_by(|left, right| (&left.0, left.1).cmp(&(&right.0, right.1)));
    if !settings.original {
        bestones.reverse();
    }
    bestones.truncate(2);
    let years: Vec<i64> = bestones
        .iter()
        .filter_map(|(pattern, _)| year.captures(pattern).and_then(|groups| group(pattern, &groups, 1)?.parse().ok()))
        .collect();
    let (min_year, max_year) = (i64::from(settings.min.year()), i64::from(settings.max.year()));
    let validation: Vec<bool> = years.iter().map(|year| (min_year..=max_year).contains(year)).collect();
    if validation.iter().all(|valid| *valid) {
        if years.len() < 2 {
            return None;
        }
        let (first, second) = (bestones[0].1, bestones[1].1);
        if first != second && years[1] != years[0] && second as f64 / first as f64 > 0.5 {
            caught(&bestones[1].0)
        } else {
            caught(&bestones[0].0)
        }
    } else {
        validation.iter().position(|valid| *valid).and_then(|index| caught(&bestones[index].0))
    }
}

/// The likeliest match of `pattern` in the page, with `catch`'s groups in it.
fn search_pattern(
    htmlstring: &str,
    pattern: &Pattern,
    catch: &Pattern,
    year: &Pattern,
    settings: &Settings,
) -> Option<Found> {
    let candidates = plausible_year_filter(htmlstring, pattern, year, settings);
    select_candidate(&candidates, catch, year, settings)
}

/// The first three groups of a match.
fn ymd_parts(bestmatch: &Option<Found>) -> Option<[&str; 3]> {
    let (text, groups) = bestmatch.as_ref()?;
    Some([group(text, groups, 1)?, group(text, groups, 2)?, group(text, groups, 3)?])
}

/// The day-first matches turned into `YYYY-MM-DD`, then the likeliest one, written out.
fn search_normalized(
    htmlstring: &str,
    pattern: &Pattern,
    year: &Pattern,
    normalizer: impl Fn(&str) -> Option<String>,
    copyear: i64,
    settings: &Settings,
) -> Option<String> {
    let candidates = plausible_year_filter(htmlstring, pattern, year, settings);
    let mut normalized: Vec<(String, usize)> = Vec::new();
    for (item, count) in candidates {
        let Some(key) = normalizer(&item) else { continue };
        match normalized.iter_mut().find(|(seen, _)| *seen == key) {
            Some((_, total)) => *total += count,
            None => normalized.push((key, count)),
        }
    }
    let bestmatch = select_candidate(&normalized, &YMD_PATTERN, &YEAR_PATTERN, settings);
    filter_ymd_candidate(ymd_parts(&bestmatch), copyear, settings)
}

fn search_and_filter(
    htmlstring: &str,
    pattern: &Pattern,
    catch: &Pattern,
    copyear: i64,
    settings: &Settings,
) -> Option<String> {
    let bestmatch = search_pattern(htmlstring, pattern, catch, &YEAR_PATTERN, settings);
    filter_ymd_candidate(ymd_parts(&bestmatch), copyear, settings)
}

/// The date written out when it is not older than the copyright year (0: none).
fn finalize_candidate(date: Option<Stamp>, copyear: i64, settings: &Settings) -> Option<String> {
    let date = date.filter(|date| copyear == 0 || i64::from(date.year()) >= copyear)?;
    validate_and_convert(Some(date), settings)
}

/// The number in group `index` of a match.
fn group_number(bestmatch: &Found, index: usize) -> Option<i64> {
    group(&bestmatch.0, &bestmatch.1, index)?.parse().ok()
}

/// Date patterns in the whole page: the copyright year, three components, two, then one.
fn search_page(htmlstring: &str, settings: &Settings) -> Option<String> {
    let mut copyear = 0;
    if let Some(bestmatch) = search_pattern(htmlstring, &COPYRIGHT_PATTERN, &YEAR_PATTERN, &YEAR_PATTERN, settings)
        && let Some(year) = group_number(&bestmatch, 1)
        && Stamp::date(year, 1, 1).is_some_and(|date| in_range(&date, &settings.min, &settings.max))
    {
        copyear = year;
    }
    for pattern in [&*THREE_PATTERN, &*THREE_LOOSE_PATTERN] {
        if let Some(found) = search_and_filter(htmlstring, pattern, &THREE_LOOSE_CATCH, copyear, settings) {
            return Some(found);
        }
    }
    let day_first = |item: &str| normalize_match(&THREE_COMP_REGEX_A, item);
    if let Some(found) =
        search_normalized(htmlstring, &SELECT_YMD_PATTERN, &SELECT_YMD_YEAR, day_first, copyear, settings)
    {
        return Some(found);
    }
    if let Some(found) = search_and_filter(htmlstring, &DATESTRINGS_PATTERN, &DATESTRINGS_CATCH, copyear, settings) {
        return Some(found);
    }
    let short = |item: &str| normalize_match(&THREE_COMP_REGEX_B, item);
    if let Some(found) = search_normalized(htmlstring, &SLASHES_PATTERN, &SLASHES_YEAR, short, copyear, settings) {
        return Some(found);
    }
    // two components
    if let Some(bestmatch) = search_pattern(htmlstring, &YYYYMM_PATTERN, &YYYYMM_CATCH, &YEAR_PATTERN, settings) {
        let date = group_number(&bestmatch, 1)
            .zip(group_number(&bestmatch, 2))
            .and_then(|(year, month)| Stamp::date(year, month, 1));
        if let Some(found) = finalize_candidate(date, copyear, settings) {
            return Some(found);
        }
    }
    if let Some(found) =
        search_normalized(htmlstring, &MMYYYY_PATTERN, &SELECT_YMD_YEAR, normalize_two_comp, copyear, settings)
    {
        return Some(found);
    }
    if let Some(found) = finalize_candidate(regex_parse(htmlstring), copyear, settings) {
        return Some(found);
    }
    // the copyright year
    if copyear != 0 {
        return Stamp::date(copyear, 1, 1).map(|date| date.format(&settings.format));
    }
    // one component
    let bestmatch = search_pattern(htmlstring, &SIMPLE_PATTERN, &YEAR_PATTERN, &YEAR_PATTERN, settings)?;
    finalize_candidate(group_number(&bestmatch, 1).and_then(|year| Stamp::date(year, 1, 1)), copyear, settings)
}

#[cfg(test)]
mod tests;
