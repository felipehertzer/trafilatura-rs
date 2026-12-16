//! Extraction options, the extracted document, and the element lists every stage shares.

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::config::Config;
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

/// The output formats; `Python` is the document itself, for `bare_extraction` only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Format {
    Csv,
    Html,
    Json,
    Markdown,
    #[default]
    Txt,
    Xml,
    XmlTei,
    Python,
}

impl Format {
    /// The format of a name (`txt`, `markdown`, `xmltei`...).
    pub fn parse(name: &str) -> Option<Format> {
        Some(match name {
            "csv" => Format::Csv,
            "html" => Format::Html,
            "json" => Format::Json,
            "markdown" => Format::Markdown,
            "txt" => Format::Txt,
            "xml" => Format::Xml,
            "xmltei" => Format::XmlTei,
            "python" => Format::Python,
            _ => return None,
        })
    }

    /// The format's name.
    pub fn name(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Html => "html",
            Format::Json => "json",
            Format::Markdown => "markdown",
            Format::Txt => "txt",
            Format::Xml => "xml",
            Format::XmlTei => "xmltei",
            Format::Python => "python",
        }
    }

    /// The text formats, whose metadata header holds only the ID and fingerprint.
    pub fn is_text(self) -> bool {
        matches!(self, Format::Markdown | Format::Txt)
    }
}

/// What the date extraction is told.
#[derive(Clone, Debug, PartialEq)]
pub struct DateParams {
    /// The original publication date rather than the last update.
    pub original_date: bool,
    /// Search the whole page when the usual places hold no date.
    pub extensive_search: bool,
    /// The latest date taken, `YYYY-MM-DD`; None for the day of each extraction.
    pub max_date: Option<String>,
    /// The earliest date taken, `YYYY-MM-DD`.
    pub min_date: Option<String>,
    /// The date's format, as strftime writes it (`%Y-%m-%d` by default).
    pub outputformat: Option<String>,
    /// An explicit ISO timestamp from the page's metadata or its own article's JSON-LD, kept as
    /// written (offset and fractions of a second); the date as usual when there is none.
    pub preserve_timestamp: bool,
}

impl DateParams {
    /// The defaults: the original date, up to the day of the extraction.
    pub fn new(extensive: bool) -> DateParams {
        DateParams {
            original_date: true,
            extensive_search: extensive,
            max_date: None,
            min_date: None,
            outputformat: None,
            preserve_timestamp: false,
        }
    }
}

/// The extraction's options.
#[derive(Clone, Debug)]
pub struct Options {
    pub config: Config,
    pub format: Format,
    /// Skip the fallback extractors (readability, jusText) and their comparison.
    pub fast: bool,
    pub focus: Focus,
    /// Capture the comment sections apart.
    pub comments: bool,
    pub formatting: bool,
    pub links: bool,
    /// Links written as numbered references (`[text][1]`, the targets listed at the end) in text
    /// and Markdown.
    pub link_references: bool,
    pub images: bool,
    /// Extract the tables.
    pub tables: bool,
    /// Leave out the segments seen too often, and the documents seen before.
    pub dedup: bool,
    /// The cache of the texts seen, instead of the shared one.
    pub dedup_cache: Option<std::sync::Arc<crate::deduplication::LruCache>>,
    /// The texts this extraction counted (set for each extraction).
    pub dedup_seen: Option<crate::deduplication::SeenTexts>,
    /// The language a document must be in (ISO 639-1).
    pub lang: Option<String>,
    pub min_extracted_size: usize,
    pub min_output_size: usize,
    pub min_output_comm_size: usize,
    pub min_duplcheck_size: usize,
    pub max_repetitions: usize,
    pub max_file_size: usize,
    pub min_file_size: usize,
    pub max_tree_size: Option<usize>,
    /// Where the page comes from, for the logs.
    pub source: Option<String>,
    /// The page's URL; once the page is loaded, the URL its links resolve against.
    pub url: Option<String>,
    /// Metadata asked for; `with_metadata()` says whether the options extract it.
    pub with_metadata: bool,
    /// Only documents with a date, a title and a URL.
    pub only_with_metadata: bool,
    pub tei_validation: bool,
    pub date_params: DateParams,
    pub author_blacklist: HashSet<String>,
    pub url_blacklist: HashSet<String>,
    /// The elements the cleaning removes with their content (the fork's MANUALLY_CLEANED, which
    /// its users change at run time).
    pub cleaned_tags: Vec<String>,
    /// The elements the cleaning unwraps, their content kept (the fork's MANUALLY_STRIPPED).
    pub stripped_tags: Vec<String>,
}

impl Default for Options {
    fn default() -> Options {
        Options::with_config(Config::default())
    }
}

impl Options {
    /// The defaults, with the sizes of a settings file.
    pub fn with_config(config: Config) -> Options {
        let size = |key: &str| config.get_int(key).map_or(0, |value| value.max(0) as usize);
        Options {
            format: Format::Txt,
            fast: false,
            focus: Focus::Balanced,
            comments: true,
            formatting: false,
            links: false,
            link_references: false,
            images: false,
            tables: true,
            dedup: false,
            dedup_cache: None,
            dedup_seen: None,
            lang: None,
            min_extracted_size: size("MIN_EXTRACTED_SIZE"),
            min_output_size: size("MIN_OUTPUT_SIZE"),
            min_output_comm_size: size("MIN_OUTPUT_COMM_SIZE"),
            min_duplcheck_size: size("MIN_DUPLCHECK_SIZE"),
            max_repetitions: size("MAX_REPETITIONS"),
            max_file_size: size("MAX_FILE_SIZE"),
            min_file_size: size("MIN_FILE_SIZE"),
            max_tree_size: config.get_optional_int("MAX_TREE_SIZE"),
            source: None,
            url: None,
            with_metadata: false,
            only_with_metadata: false,
            tei_validation: false,
            date_params: DateParams::new(config.get_bool("EXTENSIVE_DATE_SEARCH").unwrap_or(true)),
            author_blacklist: HashSet::new(),
            url_blacklist: HashSet::new(),
            cleaned_tags: MANUALLY_CLEANED.iter().map(|tag| (*tag).to_owned()).collect(),
            stripped_tags: MANUALLY_STRIPPED.iter().map(|tag| (*tag).to_owned()).collect(),
            config,
        }
    }
}

impl Options {
    /// Whether the extraction reads the metadata: asked for, or needed by the other options
    /// (metadata required, blacklists, TEI output), as they are now.
    pub fn with_metadata(&self) -> bool {
        self.with_metadata
            || self.only_with_metadata
            || !self.url_blacklist.is_empty()
            || !self.author_blacklist.is_empty()
            || self.format == Format::XmlTei
    }

    /// The options for a page at `url`: its URL set, and the source following it unless the
    /// caller gave one of its own.
    pub fn for_url(&self, url: &str) -> Options {
        let mut options = self.clone();
        if options.url.as_deref() != Some(url) {
            if options.source.is_none() || options.source == options.url {
                options.source = Some(url.to_owned());
            }
            options.url = Some(url.to_owned());
        }
        options
    }
}

/// The keyword arguments of `bare_extraction` and `extract`, with their defaults (`extract`'s
/// output format, txt; `bare_extraction`'s is python).
#[derive(Clone, Debug)]
pub struct Args {
    pub url: Option<String>,
    pub record_id: Option<String>,
    pub fast: bool,
    pub favor_precision: bool,
    pub favor_recall: bool,
    pub include_comments: bool,
    pub output_format: Format,
    pub tei_validation: bool,
    pub target_language: Option<String>,
    pub include_tables: bool,
    pub include_images: bool,
    /// Markdown implies formatting unless this says otherwise.
    pub include_formatting: Option<bool>,
    pub include_links: bool,
    /// The links as numbered references (the fork's `include_links="reference"`), links on.
    pub link_references: bool,
    pub deduplicate: bool,
    /// The cache of the texts seen, instead of the shared one (deduplication on).
    pub dedup_cache: Option<std::sync::Arc<crate::deduplication::LruCache>>,
    pub date_extraction_params: Option<DateParams>,
    pub with_metadata: bool,
    pub only_with_metadata: bool,
    pub url_blacklist: HashSet<String>,
    pub author_blacklist: HashSet<String>,
    pub prune_xpath: Vec<String>,
    pub config: Option<Config>,
}

impl Default for Args {
    fn default() -> Args {
        Args {
            url: None,
            record_id: None,
            fast: false,
            favor_precision: false,
            favor_recall: false,
            include_comments: true,
            output_format: Format::Txt,
            tei_validation: false,
            target_language: None,
            include_tables: true,
            include_images: false,
            include_formatting: None,
            include_links: false,
            link_references: false,
            deduplicate: false,
            dedup_cache: None,
            date_extraction_params: None,
            with_metadata: false,
            only_with_metadata: false,
            url_blacklist: HashSet::new(),
            author_blacklist: HashSet::new(),
            prune_xpath: Vec::new(),
            config: None,
        }
    }
}

impl Args {
    /// The options the arguments make.
    pub fn options(&self) -> Options {
        let mut options = Options::with_config(self.config.clone().unwrap_or_default());
        options.format = self.output_format;
        options.source = self.url.clone();
        options.fast = self.fast;
        options.focus = if self.favor_recall {
            Focus::Recall
        } else if self.favor_precision {
            Focus::Precision
        } else {
            Focus::Balanced
        };
        options.comments = self.include_comments;
        options.formatting = self.include_formatting.unwrap_or(self.output_format == Format::Markdown);
        options.links = self.include_links || self.link_references;
        options.link_references = self.link_references;
        options.images = self.include_images;
        options.tables = self.include_tables;
        options.dedup = self.deduplicate || self.dedup_cache.is_some();
        options.dedup_cache.clone_from(&self.dedup_cache);
        options.lang = self.target_language.clone();
        options.url = self.url.clone();
        options.only_with_metadata = self.only_with_metadata;
        options.tei_validation = self.tei_validation;
        options.author_blacklist = self.author_blacklist.clone();
        options.url_blacklist = self.url_blacklist.clone();
        options.with_metadata = self.with_metadata;
        if let Some(params) = &self.date_extraction_params {
            options.date_params = params.clone();
        }
        options
    }

    /// The prune expressions compiled.
    pub fn prune_expressions(&self) -> Result<Vec<XPath>, String> {
        self.prune_xpath.iter().map(|source| XPath::new(source)).collect()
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
    /// The day of the extraction.
    pub filedate: Option<String>,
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

fn cookie_consent_expression() -> String {
    format!(
        ".//*[(@class and re:test(@class, '{COOKIE_CONSENT}', 'i')) or (@id and re:test(@id, '{COOKIE_CONSENT}', 'i'))]"
    )
}

/// Cookie and consent banners, which readability's copy of the page goes without.
pub static COOKIE_CONSENT_XPATH: LazyLock<XPath> = LazyLock::new(|| XPath::compiled(&cookie_consent_expression()));

/// What baseline(), html2txt() and the jusText walker leave out: asides, footers, scripts,
/// styles, SVG, templates and cookie or consent banners.
pub static BASIC_CLEAN_XPATH: LazyLock<XPath> = LazyLock::new(|| {
    XPath::compiled(&format!(
        ".//aside|.//div[contains(@class|@id, 'footer')]|.//fencedframe|.//footer|.//script|.//style|.//svg|.//template\
         |{}",
        cookie_consent_expression()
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
