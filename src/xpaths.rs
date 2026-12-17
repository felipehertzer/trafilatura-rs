//! The expressions that find the main text and filter it, and the ones metadata reads, built
//! from the same token lists as the fork's `xpaths.py`.

use std::sync::LazyLock;

use crate::pattern::Pattern;
use crate::tree::{Dom, Node};
use crate::xpath::XPath;

/// The tokens as a regex alternation; an empty group is refused (it would match every element).
pub fn alt(tokens: &[&str]) -> String {
    assert!(!tokens.is_empty(), "an empty token group would match every element");
    tokens.join("|")
}

/// The tokens of every group, as one alternation.
fn alt_all(groups: &[&[&str]]) -> String {
    alt(&groups.iter().flat_map(|group| group.iter().copied()).collect::<Vec<_>>())
}

// ---- 1. content ----

const ARTICLE_CONTENT_ID: &[&str] =
    &["(?:entry|article|art)-content", "article__content", "article(?:-|__)?body", "articleBody", "body-text"];
const ARTICLE_CONTENT_CLASS: &[&str] = &[
    "post[-_]text",
    "post-body",
    "post-?entry",
    "post[-_]?content",
    "postContent",
    "post_inner_wrapper",
    "article-?text",
    "articleText",
    "(?:entry|page|text|article|art)-content",
    "article__content",
    "article(?:-|__)?body",
    "articleBody",
    "ArticleContent",
    "body-text",
    "article__container",
];
const STORY_ID: &[&str] = &["^primary", "story-body"];
const STORY_CLASS: &[&str] = &[
    "^article ",
    "post-bodycopy",
    "story-?content",
    "(?:theme|blog|section|single)-content",
    "single-post",
    "main-column",
    "wpb_text_column",
    "story-body",
    "field-body",
];
const MAIN_CONTENT_ID: &[&str] = &["content-main", "content-body", "contentBody"];
const MAIN_CONTENT_CLASS: &[&str] = &["content[-_]main", "content(?:-|__)body"];

pub static BODY_XPATH: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![
        XPath::compiled(&format!(
            ".//*[self::article or self::div or self::main or self::section][\
             @class='post' or @class='entry' or \
             @itemprop='articleBody' or @id='articleContent' or \
             (@id and re:test(@id, '{}')) or \
             (@class and re:test(@class, '{}'))\
             ][1]",
            alt(ARTICLE_CONTENT_ID),
            alt(ARTICLE_CONTENT_CLASS)
        )),
        XPath::compiled("(.//article)[1]"),
        XPath::compiled(&format!(
            "(.//*[self::article or self::div or self::main or self::section][\
             @role='article' or \
             @id='article' or @id='story' or \
             @class='postarea' or @class='art-postcontent' or @class='text' or @class='cell' or @class='story' or \
             (@id and re:test(@id, '{}')) or \
             (@class and re:test(@class, 'fulltext', 'i')) or \
             (@class and re:test(@class, '{}'))\
             ])[1]",
            alt(STORY_ID),
            alt(STORY_CLASS)
        )),
        XPath::compiled(&format!(
            "(.//*[self::article or self::div or self::main or self::section][\
             @id='content' or @class='content' or \
             (@id and re:test(@id, '{}')) or \
             (@class and re:test(@class, '{}')) or \
             contains(translate(@id, 'CM','cm'), 'main-content') or contains(translate(@class, 'CM','cm'), 'main-content') or \
             contains(translate(@class, 'CP','cp'), 'page-content')\
             ])[1]",
            alt(MAIN_CONTENT_ID),
            alt(MAIN_CONTENT_CLASS)
        )),
        XPath::compiled(
            "(.//*[self::article or self::div or self::section][\
             starts-with(@class, 'main') or starts-with(@id, 'main') or starts-with(@role, 'main')])[1]|(.//main)[1]",
        ),
    ]
});

pub static COMMENTS_XPATH: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![
        XPath::compiled(
            ".//*[self::div or self::list or self::section][\
             re:test(@id|@class, 'comment-?list') or \
             re:test(@class, 'comment-page|comments-content|post-comments')]",
        ),
        XPath::compiled(
            ".//*[self::div or self::section or self::list][\
             re:test(@id|@class, '^comment[s-]') or \
             re:test(@class, '^Comments|article-comments')]",
        ),
        XPath::compiled(
            ".//*[self::div or self::section or self::list][\
             (@id and re:test(@id, '^(?:comol|disqus_thread|dsq-comments)'))]",
        ),
        XPath::compiled(".//*[self::div or self::section][starts-with(@id, 'social') or contains(@class, 'comment')]"),
    ]
});

const COMMENTS_ID: &str = "[Cc]omment(?!ary)|comol";
const COMMENTS_CLASS: &str = "^[Cc]omment(?!ary)|(?:^|\\s)_?[0-9a-f]{8,}-[Cc]omment(?!ary)\
|(?:^|\\s)(?!(?:has|no|with|show|open|closed)-)[\\w]+-comments(?:\\s|$)";

fn viafoura() -> XPath {
    XPath::compiled(".//*[re:test(@class, '(?:^|\\s)viafoura') or starts-with(local-name(), 'vf-')]")
}

pub static REMOVE_COMMENTS_XPATH: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![
        XPath::compiled(&format!(
            ".//*[self::div or self::list or self::section or self::details][\
             (@id and re:test(@id, '^(?:{COMMENTS_ID}|disqus_thread|dsq-comments)')) or \
             (@class and re:test(@class, '{COMMENTS_CLASS}'))]"
        )),
        viafoura(),
    ]
});

pub static REMOVE_COMMENTS_AND_LISTS_XPATH: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![
        XPath::compiled(&format!(
            ".//*[self::div or self::list or self::section or self::details or self::ol or self::ul][\
             (@id and re:test(@id, '^(?:{COMMENTS_ID}|disqus_thread|dsq-comments)')) or \
             (@class and re:test(@class, '{COMMENTS_CLASS}'))][\
             not(self::ol or self::ul) or (@id and re:test(@id, '^(?:{COMMENTS_ID})')) or (@class and re:test(@class, '{COMMENTS_CLASS}'))][\
             not(.//h1)]"
        )),
        viafoura(),
    ]
});

/// Infinite-scroll containers, whatever they hold.
pub static APPENDED_ARTICLES_XPATH: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![XPath::compiled(
        ".//*[self::div or self::section or self::aside][\
         (@id and re:test(@id, 'mvp-post-add-(?:box|wrap)|infinite-?scroll')) or \
         (@class and re:test(@class, 'mvp-post-add-(?:box|wrap)|infinite-?scroll'))]",
    )]
});

/// The raw-tree prune: an infinite-scroll shell holding neither the h1 nor the first h2, Zox News
/// follow-up boxes, and Elementor share buttons.
pub static RAW_TREE_PRUNE_XPATH: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![
        XPath::compiled(
            ".//*[self::div or self::section or self::aside][\
             (@id and re:test(@id, 'mvp-post-add-(?:box|wrap)|infinite-?scroll')) or \
             (@class and re:test(@class, 'mvp-post-add-(?:box|wrap)|infinite-?scroll'))][\
             (@id and re:test(@id, 'mvp-post-add-(?:box|wrap)')) or \
             (@class and re:test(@class, 'mvp-post-add-(?:box|wrap)')) or \
             (not(.//h1) and not(.//h2[not(//h1) and not(preceding::h2)]))]",
        ),
        XPath::compiled(".//*[self::div or self::section or self::aside][contains(@class, 'elementor-share-buttons')]"),
    ]
});

/// The raw-tree prune of a page without an infinite-scroll container.
pub static RAW_TREE_PRUNE_NO_CONTAINER_XPATH: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![XPath::compiled(
        ".//*[self::div or self::section or self::aside][contains(@class, 'elementor-share-buttons')]",
    )]
});

const SHARE_SOCIAL_ID_CLASS: &[&str] = &["^shar", "social", "viral"];
const NEWSLETTER_ID_CLASS: &[&str] = &["newsletter", "syndication"];
const CONSENT_ID_CLASS: &[&str] = &["cookie"];
const TAGS_ID_CLASS: &[&str] = &["tags"];
const UI_CHROME_ID_CLASS: &[&str] = &["sidebar", "banner", "bread-?crumb", "button"];
const AUTHOR_ID_CLASS: &[&str] = &["author"];

const LEGACY_SITE_ID: &[&str] = &["^(?:jp-|dpsp-content)", "bmdh"];
const FOOTER_ID: &[&str] = &["footer", "Footer"];
const SHARE_ID: &[&str] = &["share", "Share"];
const NAV_ID: &[&str] = &["nav", "Nav", "menu"];
const RELATED_ID: &[&str] = &["related"];
const UI_CHROME_ID: &[&str] = &["message-container"];
const PAYWALL_ID: &[&str] = &["premium"];
const AD_ID: &[&str] = &["^ad-"];

const NAV_CLASS: &[&str] = &["^(?:nav|post-nav|ZendeskForm)", "subnav", "avigation", "navbar", "navbox", "menu", "bar"];
const AD_CLASS: &[&str] = &[
    " ad ",
    "-ad-",
    "(?:^| )ad-",
    "dfp[Aa]d",
    "(?:^| )adv(?:$| )",
    r"(?:^|\s)(?:js-)?(?:ad-?block|adchecker)(?:-notice|-screen)?(?:\s|$)",
    "outbrain",
    "taboola",
    "criteo",
    "paid-?content",
    "widget",
];
const FOOTER_CLASS: &[&str] = &["footer", "Footer"];
const AUTHOR_CLASS: &[&str] = &["byline", "Byline"];
const SHARE_CLASS: &[&str] = &["share-", "sociable", "embedded", "embed", "udio-?[Pp]layer"];
const TAGS_CLASS: &[&str] = &["tag-list"];
const CONSENT_CLASS: &[&str] = &["consent", "modal-content", "permission"];
const RELATED_CLASS: &[&str] = &["elated", "next-", "-stories", "most-popular", "more-on"];
const UI_META_CLASS: &[&str] = &[
    "meta",
    "rating",
    "attachment",
    "timestamp",
    "user-info",
    "user-profile",
    "-icon",
    "article-infos",
    "message-container",
    "slide",
    "viewport",
    "overlay",
];
const MISC_CLASS: &[&str] =
    &["options", "expand", "obfuscated", "blurred", r"(?:^|\s)(?:siu-)?preferred-source(?:\s|$)"];
const MEDIA_CLASS: &[&str] = &["video-js", "[Nn]ow[-_][Pp]laying|NowPlaying"];
const LEGACY_SITE_CLASS: &[&str] = &["mol-factbox", r"\byin", "zlylin", "nfoline", "[_-]dayin"];

const CHROME_EXTRA: &[&str] = &["sidebar", "banner", "bread-?crumb"];

/// The clear page chrome among the discard tokens, by class.
pub static CHROME_CLASS: LazyLock<Pattern> = LazyLock::new(|| {
    let ads: Vec<&str> = AD_CLASS.iter().copied().filter(|token| *token != "widget").collect();
    Pattern::compiled(&alt_all(&[
        SHARE_SOCIAL_ID_CLASS,
        NEWSLETTER_ID_CLASS,
        CONSENT_ID_CLASS,
        TAGS_ID_CLASS,
        CHROME_EXTRA,
        AUTHOR_ID_CLASS,
        NAV_CLASS,
        &ads,
        FOOTER_CLASS,
        AUTHOR_CLASS,
        &SHARE_CLASS[..2],
        TAGS_CLASS,
        CONSENT_CLASS,
        RELATED_CLASS,
    ]))
});

/// The clear page chrome among the discard tokens, by id.
pub static CHROME_ID: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(&alt_all(&[
        SHARE_SOCIAL_ID_CLASS,
        NEWSLETTER_ID_CLASS,
        TAGS_ID_CLASS,
        CHROME_EXTRA,
        AUTHOR_ID_CLASS,
        FOOTER_ID,
        SHARE_ID,
        NAV_ID,
        RELATED_ID,
        AD_ID,
    ]))
});

pub static OVERALL_DISCARD_XPATH: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    let both: &[&[&str]] =
        &[SHARE_SOCIAL_ID_CLASS, NEWSLETTER_ID_CLASS, TAGS_ID_CLASS, UI_CHROME_ID_CLASS, AUTHOR_ID_CLASS];
    let mut ids = both.to_vec();
    ids.extend_from_slice(&[LEGACY_SITE_ID, FOOTER_ID, SHARE_ID, NAV_ID, RELATED_ID, UI_CHROME_ID, PAYWALL_ID, AD_ID]);
    let mut classes = both.to_vec();
    classes.extend_from_slice(&[
        NAV_CLASS,
        AD_CLASS,
        FOOTER_CLASS,
        AUTHOR_CLASS,
        SHARE_CLASS,
        TAGS_CLASS,
        CONSENT_CLASS,
        RELATED_CLASS,
        UI_META_CLASS,
        MISC_CLASS,
        MEDIA_CLASS,
        LEGACY_SITE_CLASS,
    ]);
    vec![
        XPath::compiled(&format!(
            ".//*[self::div or self::item or self::list or self::p or self::section or self::span][\
             @data-lp-replacement-content or \
             contains(translate(@role, 'N', 'n'), 'nav') or \
             contains(@data-component, 'MostPopularStories') or \
             ((@id or @class) and re:test(@id|@class, '{}')) or \
             (@id and re:test(@id, '{}')) or \
             (@class and re:test(@class, '{}'))]",
            alt(CONSENT_ID_CLASS),
            alt_all(&ids),
            alt_all(&classes)
        )),
        XPath::compiled(
            ".//*[@class='comments-title' or \
             starts-with(@id|@class, 'reply-') or \
             ((@id or @style) and re:test(@id|@style, 'hidden')) or \
             contains(@style, 'display:none') or contains(@style, 'display: none') or \
             (@id and re:test(@id, 'reader-comments|akismet')) or \
             (@class and re:test(@class, '^hide-|comments-title|nocomments|-reply-|message|akismet|suggest-links|-hide-|hide-print| hidden| hide|noprint|notloaded')) or \
             (@aria-hidden='true' and not(@itemprop='articleBody'))]",
        ),
        XPath::compiled(&format!(".//quote[re:test(@class, '{}')]", alt(&RELATED_CLASS[..1]))),
    ]
});

pub static TEASER_DISCARD_XPATH: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![XPath::compiled(
        ".//*[self::div or self::item or self::list or self::p or self::section or self::span][\
         contains(translate(@id, 'T', 't'), 'teaser') or contains(translate(@class, 'T', 't'), 'teaser')]",
    )]
});

pub static PRECISION_DISCARD_XPATH: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![
        XPath::compiled(".//header"),
        XPath::compiled(
            ".//*[self::div or self::item or self::list or self::p or self::section or self::span][\
             re:test(@id|@class, '(^|\\s)bottom|bottom(\\s|$)') or re:test(@id|@class, '(^|\\s)link(\\s|$)') or \
             contains(@style, 'border')]",
        ),
    ]
});

pub static DISCARD_IMAGE_ELEMENTS: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![XPath::compiled(
        ".//*[self::div or self::item or self::list or self::p or self::section or self::span][\
         contains(@id, 'caption') or contains(@class, 'caption')]",
    )]
});

pub static COMMENTS_DISCARD_XPATH: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![
        XPath::compiled(".//*[self::div or self::section][starts-with(@id, 'respond')]"),
        XPath::compiled(".//cite|.//quote"),
        XPath::compiled(
            ".//*[@class='comments-title' or contains(@style, 'display:none') or \
             (@class and re:test(@class, 'comments-title|nocomments|-reply-|message|signin')) or \
             ((@id or @class) and re:test(@id|@class, '^reply-|akismet'))]",
        ),
    ]
});

/// Comment text held directly in divs.
pub static COMMENTS_DIV_TEXT_XPATH: LazyLock<XPath> =
    LazyLock::new(|| XPath::compiled(".//div[not(.//div or .//p or .//list)][string-length(normalize-space()) >= 80]"));

// ---- 2. metadata ----

static AUTHOR_DISCARD_ID: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled("^comments|comment-?list|ProductReviews"));
static AUTHOR_DISCARD_CLASS: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        "^[Cc]omments|commentlist|comments-list|sidebar|is-hidden|quote|embedly-instagram|\
         article-(?:share|support)|print|category|meta-date|meta-reviewer|meta-status\
         |(?:^|\\s)(?!(?:has|no|with|show|open|closed)-)\\w+-comments(?:\\s|$)\
         |(?:^|\\s)(?:cat|tags?)-links(?:\\s|$)",
    )
});
static AUTHOR_CLASS_SPECIFIC: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled("author[- ]?name|AuthorName|authorName"));
static AUTHOR_ID_GENERIC: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("author|zuozhe|bianji|xiaobian"));
static AUTHOR_CLASS_GENERIC: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled("author|channel-name|zuozhe|bianji|xiaobian|submitted-by|posted-by|journalist-name")
});
static AUTHOR_ID_ANY: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("[Aa]uthor"));
static AUTHOR_CLASS_ANY: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled("[Aa]uthor|screenname|writer|[Bb]yline"));
static AUTHOR_POST_CONTAINER: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"(?:^|\s)(?:hentry|status-publish)(?:\s|$)"));
static AUTHOR_BIO_CLASS: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"(?:^|\s)author-(?:about|bio|description)(?:\s|$)"));
static AUTHOR_NAME_OR_TITLE_CLASS: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled("[Aa]uthor-?(?:[Nn]ame|[Tt]itle)"));
static AUTHOR_META_LABEL_CLASS: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"meta[-_]+(?:title|label)(?:\s|$)"));
static AUTHOR_MENTION: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("[Aa]uthor"));
static TEASER_TITLE_CLASS: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"(?:^|\s)(?:[\w-]*[-_])?(?:title|headline)(?:\s|$)"));

const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];

fn class(dom: &Dom, node: Node) -> &str {
    dom.get_or_empty(node, "class")
}

/// The element is or holds an author box's prose, which holds no name heading.
fn holds_author_bio(dom: &Dom, elem: Node) -> bool {
    dom.iter(elem).into_iter().filter(|bio| AUTHOR_BIO_CLASS.is_match(class(dom, *bio))).any(|bio| {
        !dom.descendants(bio)
            .into_iter()
            .any(|sub| HEADINGS.contains(&dom.tag(sub)) || AUTHOR_NAME_OR_TITLE_CLASS.is_match(class(dom, sub)))
    })
}

/// The element's whole text is the text of the first meta item label it holds.
fn is_meta_label_only(dom: &Dom, elem: Node) -> bool {
    let label = dom.descendants(elem).into_iter().find(|sub| AUTHOR_META_LABEL_CLASS.is_match(class(dom, *sub)));
    match label {
        Some(label) => {
            let words = |node: Node| dom.text_content(node).split_whitespace().map(str::to_owned).collect::<Vec<_>>();
            words(elem) == words(label)
        }
        None => false,
    }
}

/// The element holds a linked heading not naming the author, or sits in a link around a heading
/// or a title.
fn is_teaser(dom: &Dom, elem: Node) -> bool {
    for heading in dom.iter_tags(elem, HEADINGS) {
        let links: Vec<Node> = dom.descendants(heading).into_iter().filter(|link| dom.is(*link, "a")).collect();
        let linked = links.iter().any(|link| dom.has(*link, "href"))
            || dom.ancestors(heading).into_iter().any(|link| dom.is(link, "a") && dom.has(link, "href"));
        let names_author = AUTHOR_MENTION.is_match(class(dom, heading))
            || links
                .iter()
                .any(|link| dom.get(*link, "rel") == Some("author") || AUTHOR_MENTION.is_match(class(dom, *link)));
        if linked && !names_author {
            return true;
        }
    }
    dom.ancestors(elem).into_iter().filter(|link| dom.is(*link, "a")).any(|link| {
        dom.has(link, "href")
            && dom
                .descendants(link)
                .into_iter()
                .any(|sub| HEADINGS.contains(&dom.tag(sub)) || TEASER_TITLE_CLASS.is_match(class(dom, sub)))
    })
}

fn not_disqualified(dom: &Dom, elem: Node) -> bool {
    !holds_author_bio(dom, elem) && !is_meta_label_only(dom, elem) && !is_teaser(dom, elem)
}

/// Specific and almost specific author markers.
pub fn author_specific(dom: &Dom, tree: Node) -> Vec<Node> {
    dom.iter_tags(tree, &["a", "address", "div", "link", "p", "span", "strong", "author"])
        .into_iter()
        .filter(|elem| {
            let elem = *elem;
            (dom.is(elem, "author")
                || dom.get(elem, "rel") == Some("author")
                || dom.get(elem, "id") == Some("author")
                || dom.get(elem, "class") == Some("author")
                || dom.get(elem, "itemprop") == Some("author name")
                || (dom.is(elem, "a") && class(dom, elem).split_whitespace().any(|token| token == "author-link"))
                || matches!(dom.get(elem, "data-testid"), Some("AuthorCard" | "AuthorURL"))
                || AUTHOR_CLASS_SPECIFIC.is_match(class(dom, elem)))
                && not_disqualified(dom, elem)
        })
        .collect()
}

/// Almost generic and generic author markers.
pub fn author_generic(dom: &Dom, tree: Node) -> Vec<Node> {
    dom.iter_tags(tree, &["a", "div", "h3", "h4", "p", "span"])
        .into_iter()
        .filter(|elem| {
            let elem = *elem;
            (matches!(dom.get(elem, "class"), Some("byline" | "username" | "byl" | "BBL"))
                || dom.get_or_empty(elem, "itemprop").contains("author")
                || AUTHOR_ID_GENERIC.is_match(dom.get_or_empty(elem, "id"))
                || AUTHOR_CLASS_GENERIC.is_match(class(dom, elem)))
                && !AUTHOR_POST_CONTAINER.is_match(class(dom, elem))
                && not_disqualified(dom, elem)
        })
        .collect()
}

/// Last resort: any element.
pub fn author_any(dom: &Dom, tree: Node) -> Vec<Node> {
    dom.iter(tree)
        .into_iter()
        .filter(|elem| {
            let elem = *elem;
            (dom.get_or_empty(elem, "data-component").contains("Byline")
                || dom.get_or_empty(elem, "itemprop").contains("author")
                || AUTHOR_ID_ANY.is_match(dom.get_or_empty(elem, "id"))
                || AUTHOR_CLASS_ANY.is_match(class(dom, elem)))
                && !AUTHOR_POST_CONTAINER.is_match(class(dom, elem))
                && not_disqualified(dom, elem)
        })
        .collect()
}

/// The author markers, most specific first.
pub const AUTHOR_XPATHS: &[fn(&Dom, Node) -> Vec<Node>] = &[author_specific, author_generic, author_any];

/// Comments, titles, dates and other sections misleading author detection; not the page's wrapper.
pub fn author_discard(dom: &Dom, tree: Node) -> Vec<Node> {
    dom.iter_tags(tree, &["a", "div", "section", "span"])
        .into_iter()
        .filter(|elem| {
            let elem = *elem;
            (matches!(dom.get(elem, "class"), Some("title" | "date"))
                || AUTHOR_DISCARD_ID.is_match(dom.get_or_empty(elem, "id"))
                || AUTHOR_DISCARD_CLASS.is_match(class(dom, elem))
                || dom.get_or_empty(elem, "data-component").contains("Figure"))
                && dom.iter_tags(elem, &["h1"]).is_empty()
        })
        .collect()
}

static AUTHOR_TIMESTAMP_CLASS: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"(?:^|[\s_-])(?:date|timestamp|pubdate)(?:[A-Z\s_-]|$)"));
static AUTHOR_OR_BYLINE_CLASS: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("[Aa]uthor|[Bb]yline"));
const AUTHOR_TIMESTAMP_ATTRS: &[&str] = &["datetime", "data-timestamp", "data-date", "data-datetime"];

fn is_timestamp(dom: &Dom, elem: Node) -> bool {
    AUTHOR_TIMESTAMP_ATTRS.iter().any(|attr| dom.has(elem, attr))
        || dom.get_or_empty(elem, "itemprop").starts_with("date")
        || AUTHOR_TIMESTAMP_CLASS.is_match(class(dom, elem))
        || dom.tag(elem).contains("timestamp")
}

/// Timestamps, unless the element is or holds the author.
pub fn author_timestamps(dom: &Dom, tree: Node) -> Vec<Node> {
    dom.iter(tree)
        .into_iter()
        .filter(|elem| {
            is_timestamp(dom, *elem)
                && !dom.iter(*elem).into_iter().any(|inner| {
                    AUTHOR_OR_BYLINE_CLASS.is_match(class(dom, inner))
                        || dom.get(inner, "rel") == Some("author")
                        || dom.get(inner, "itemprop") == Some("author")
                })
        })
        .collect()
}

static AUTHOR_REL_TAG: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"(?:^|\s)tag(?:\s|$)"));
static AUTHOR_REL_AUTHOR: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"(?:^|\s)author(?:\s|$)"));
static AUTHOR_MARKED_CLASS: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"(?:^|\s)author(?:\s|$)|[Aa]uthor-?[Nn]ame"));

fn marks_author(dom: &Dom, elem: Node) -> bool {
    AUTHOR_REL_AUTHOR.is_match(dom.get_or_empty(elem, "rel"))
        || dom.get_or_empty(elem, "itemprop").contains("author")
        || AUTHOR_MARKED_CLASS.is_match(class(dom, elem))
}

/// Links the page marks as a tag, unless inside the element it marks as the author.
pub fn author_tag_links(dom: &Dom, tree: Node) -> Vec<Node> {
    dom.iter(tree)
        .into_iter()
        .filter(|elem| {
            AUTHOR_REL_TAG.is_match(dom.get_or_empty(*elem, "rel"))
                && !marks_author(dom, *elem)
                && !dom.ancestors(*elem).into_iter().any(|parent| marks_author(dom, parent))
        })
        .collect()
}

static TIME_FIGURE_SCRIPT_STYLE: LazyLock<XPath> =
    LazyLock::new(|| XPath::compiled("//time|//figure|//script|//style"));

/// Time, figure, script and style elements of the whole document.
pub fn author_time_figure_script_style(dom: &Dom, tree: Node) -> Vec<Node> {
    TIME_FIGURE_SCRIPT_STYLE.select(dom, tree)
}

/// What author detection leaves out.
pub const AUTHOR_DISCARD_XPATHS: &[fn(&Dom, Node) -> Vec<Node>] =
    &[author_discard, author_timestamps, author_tag_links, author_time_figure_script_style];

pub static CATEGORIES_XPATHS: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![
        XPath::compiled(
            "//div[(@class and re:test(@class, '^(?:post-?info|post-?meta|meta|entry-meta|entry-info|entry-utility)')) or \
             starts-with(@id, 'postpath')]/descendant::a[@href]",
        ),
        XPath::compiled(
            "//p[starts-with(@class, 'postmeta') or starts-with(@class, 'entry-categories') or \
             @class='postinfo' or @id='filedunder']/descendant::a[@href]",
        ),
        XPath::compiled(
            "//footer[starts-with(@class, 'entry-meta') or starts-with(@class, 'entry-footer')]/descendant::a[@href]",
        ),
        XPath::compiled(
            "//*[self::li or self::span][@class='post-category' or @class='postcategory' or \
             @class='entry-category' or contains(@class, 'cat-links')]/descendant::a[@href]",
        ),
        XPath::compiled("//header[@class='entry-header']/descendant::a[@href]"),
        XPath::compiled("//div[@class='row' or @class='tags']/descendant::a[@href]"),
    ]
});

pub static TAGS_XPATHS: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![
        XPath::compiled("//div[@class='tags']/descendant::a[@href]"),
        XPath::compiled("//p[starts-with(@class, 'entry-tags')]/descendant::a[@href]"),
        XPath::compiled(
            "//div[@class='row' or @class='jp-relatedposts' or @class='entry-utility' or \
             (@class and re:test(@class, '^(?:tag|postmeta|meta)'))]/descendant::a[@href]",
        ),
        XPath::compiled(
            "//*[@class='entry-meta' or contains(@class, 'topics') or contains(@class, 'tags-links')]/descendant::a[@href]",
        ),
    ]
});

pub static TITLE_XPATHS: LazyLock<Vec<XPath>> = LazyLock::new(|| {
    vec![
        XPath::compiled(
            "//*[self::h1 or self::h2][(@class and re:test(@class, '(?:post-|entry-|article-|post__)title|headline')) or \
             contains(@id, 'headline') or contains(@itemprop, 'headline')]",
        ),
        XPath::compiled("//*[@class='entry-title' or @class='post-title']"),
        XPath::compiled("//*[self::h1 or self::h2 or self::h3][contains(@class, 'title') or contains(@id, 'title')]"),
    ]
});

#[cfg(test)]
mod tests;
