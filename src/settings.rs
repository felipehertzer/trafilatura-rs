//! Extraction options, the extracted document, and the element lists every stage shares.

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::tree::{Dom, Node};
use crate::xpath::XPath;

/// What the extraction favours when it is unsure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Focus {
    #[default]
    Balanced,
    Precision,
    Recall,
}

/// The extraction's options.
#[derive(Clone, Debug)]
pub struct Options {
    /// Skip the fallback extractors (readability, jusText) and their comparison.
    pub fast: bool,
    pub focus: Focus,
    /// Capture the comment sections apart. Not in the crate yet: they are pruned from the page.
    pub comments: bool,
    pub formatting: bool,
    pub links: bool,
    pub images: bool,
    /// Keep the tables in the tree. Their own extraction is not in the crate yet.
    pub tables: bool,
    pub with_metadata: bool,
    /// The page's URL; once the page is loaded, the URL its links resolve against.
    pub url: Option<String>,
    pub author_blacklist: HashSet<String>,
    pub min_extracted_size: usize,
    pub min_output_size: usize,
    pub min_output_comm_size: usize,
    pub max_tree_size: Option<usize>,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            fast: false,
            focus: Focus::Balanced,
            comments: false,
            formatting: false,
            links: false,
            images: false,
            tables: false,
            with_metadata: false,
            url: None,
            author_blacklist: HashSet::new(),
            min_extracted_size: 250,
            min_output_size: 1,
            min_output_comm_size: 1,
            max_tree_size: None,
        }
    }
}

/// What the extraction found: the metadata, and the main text with the tree it came from.
#[derive(Clone, Debug, Default)]
pub struct Document {
    pub title: Option<String>,
    pub author: Option<String>,
    pub url: Option<String>,
    pub hostname: Option<String>,
    pub description: Option<String>,
    pub sitename: Option<String>,
    pub date: Option<String>,
    pub categories: Vec<String>,
    pub tags: Vec<String>,
    pub fingerprint: Option<String>,
    pub id: Option<String>,
    pub license: Option<String>,
    pub language: Option<String>,
    pub image: Option<String>,
    pub pagetype: Option<String>,
    pub body: Option<Node>,
    pub commentsbody: Option<Node>,
    pub raw_text: Option<String>,
    pub text: Option<String>,
    pub comments: Option<String>,
}

/// Elements removed when empty.
pub const CUT_EMPTY_ELEMS: &[&str] = &[
    "article",
    "b",
    "blockquote",
    "dd",
    "div",
    "dt",
    "em",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "i",
    "li",
    "main",
    "p",
    "pre",
    "q",
    "section",
    "span",
    "strong",
];

/// Elements removed with their content before the extraction.
pub const MANUALLY_CLEANED: &[&str] = &[
    "aside",
    "embed",
    "fencedframe",
    "footer",
    "form",
    "head",
    "iframe",
    "menu",
    "object",
    "script",
    "applet",
    "audio",
    "canvas",
    "figure",
    "map",
    "picture",
    "svg",
    "video",
    "area",
    "blink",
    "button",
    "datalist",
    "dialog",
    "frame",
    "frameset",
    "fieldset",
    "link",
    "input",
    "label",
    "legend",
    "marquee",
    "math",
    "menuitem",
    "nav",
    "noindex",
    "noscript",
    "optgroup",
    "option",
    "output",
    "param",
    "progress",
    "rp",
    "rt",
    "rtc",
    "select",
    "source",
    "style",
    "track",
    "textarea",
    "time",
    "use",
];

/// Elements unwrapped, their content kept, before the extraction.
pub const MANUALLY_STRIPPED: &[&str] = &[
    "abbr", "acronym", "address", "bdi", "bdo", "big", "cite", "data", "dfn", "font", "hgroup", "img", "ins", "mark",
    "meta", "nobr", "ruby", "small", "tbody", "template", "tfoot", "thead", "wbr",
];

const COOKIE_CONSENT: &str = "cookie[-_]?(?:banner|bar|consent|law|notice|policy|description)|notice[-_]{0,2}cookie\
|consent[-_]?(?:banner|manager|sdk)|borlabs|cookiebot|cmplz|onetrust|moove[-_]?gdpr";

/// What baseline(), html2txt() and the jusText walker leave out: asides, footers, scripts,
/// styles, SVG, templates and cookie or consent banners.
pub static BASIC_CLEAN_XPATH: LazyLock<XPath> = LazyLock::new(|| {
    XPath::compiled(&format!(
        ".//aside|.//div[contains(@class|@id, 'footer')]|.//fencedframe|.//footer|.//script|.//style|.//svg|.//template\
         |.//*[(@class and re:test(@class, '{COOKIE_CONSENT}', 'i')) or (@id and re:test(@id, '{COOKIE_CONSENT}', 'i'))]"
    ))
});

/// Interface controls baseline() leaves out: never article text.
pub static BASELINE_INTERFACE_XPATH: LazyLock<XPath> = LazyLock::new(|| {
    XPath::compiled(
        ".//button|.//dialog|.//input|.//menu|.//nav|.//select|.//textarea\
         |.//*[@role='alertdialog' or @role='banner' or @role='dialog' or @role='menu' or @role='menubar' \
         or @role='navigation' or @role='search' or @role='tab' or @role='tablist' or @role='toolbar' or @role='tooltip']\
         |.//header[not(ancestor::article or ancestor::main)]\
         |.//a[re:test(@class, '(?:^|[\\s_-])skip-?(?:link|to)', 'i')]\
         |.//a[re:test(@href, '^mailto:\\?|/(?:sharer?|shareArticle|intent/(?:tweet|post|compose)|share/url|submit|pin/create)\
         (?:\\.php)?\\?|whatsapp\\.com/send\\?', 'i')]",
    )
});

pub const TAG_CATALOG: &[&str] = &["code", "del", "head", "hi", "lb", "list", "p", "quote"];

/// Below this size an extraction counts as possibly short (recall escalation, over-pruning guard).
pub const ESCALATION_MAX_LENGTH: usize = 3000;
/// The shortest repeated span that counts as an extraction artifact.
pub const MIN_DUPLICATE_LENGTH: usize = 50;
/// The substring scans stop past this size.
pub const DEDUPE_SCAN_CAP: usize = 200_000;

/// Inline elements that fold their children into their own text.
pub const INLINE_CONSUMING: &[&str] = &["hi", "ref", "del"];
/// Those, and code: they have text, rendered as it is.
pub const INLINE_FORMATTABLE: &[&str] = &["hi", "ref", "del", "code"];
/// Those, and graphic: no text, rendered as image markup.
pub const INLINE_CARRIED: &[&str] = &["hi", "ref", "del", "code", "graphic"];

/// A new empty `<body>` for a document's main text.
pub fn new_body(dom: &mut Dom) -> Node {
    dom.element("body")
}
