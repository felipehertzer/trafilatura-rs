//! The fork's tests/filters_tests.py: the language filters, the URL blacklist, the tree size limit
//! and the pruning expressions.
//!
//! Python-only mechanics and what stands for them here:
//! - `LANGID_FLAG` is the `langid` feature: the tests that patch it off at run time are the tests of
//!   the build without the feature (`cargo test --no-default-features`).
//! - `extract(doc, options=options)` is `core::extract` with the options.

mod common;

use trafilatura::config::Config;
use trafilatura::core;
use trafilatura::parse::fromstring;
use trafilatura::settings::{Document, Format, Options};
use trafilatura::tree::Dom;
use trafilatura::utils::{LANGID, check_html_lang, detectable_languages, language_filter};

fn zero_config() -> Config {
    let mut config = Config::default();
    config.set("MIN_OUTPUT_SIZE", "0");
    config.set("MIN_EXTRACTED_SIZE", "0");
    config
}

fn zero(html: &str, set: impl FnOnce(&mut trafilatura::Args)) -> Option<String> {
    common::extract(html, |args| {
        args.config = Some(zero_config());
        set(args);
    })
}

fn html_lang(html: &str, target: &str, strict: bool) -> bool {
    let mut dom = Dom::new();
    let tree = fromstring(&mut dom, html).unwrap();
    check_html_lang(&dom, tree, target, strict)
}

fn filtered(text: &str, comments: &str, target: &str) -> bool {
    language_filter(text, comments, target, &mut Document::default())
}

#[test]
fn test_filters() {
    let doc = "<html><body><article><p>How many ages hence/Shall this our lofty scene be acted over,/In states unborn and accents yet unknown!</p></article></body></html>";
    if LANGID {
        // main text
        assert!(!filtered("Hier ist ein Text auf Deutsch", "", "de"));
        assert!(filtered("Hier ist ein Text auf Deutsch", "", "en"));
        // comments
        assert!(!filtered("Hier ist ein Text.", "Die Kommentare sind aber etwas länger.", "de"));
        // lang detection on the content
        assert!(zero(doc, |args| args.target_language = Some("de".to_owned())).is_none());
        assert!(zero(doc, |args| args.target_language = Some("en".to_owned())).is_some());
        // a language the detector cannot output: no filtering, as documented
        let available = detectable_languages().unwrap();
        assert!(["de", "en"].iter().all(|lang| available.iter().any(|known| known == lang)));
        assert!(!available.iter().any(|known| known == "zz"));
        assert!(!filtered("Hier ist ein Text auf Deutsch", "", "zz"));
        assert!(zero(doc, |args| args.target_language = Some("zz".to_owned())).is_some());
    } else {
        // no detection
        assert!(detectable_languages().is_none());
        assert!(!filtered("Hier ist ein Text.", "", "en"));
    }
    // test URL blacklist (non-empty body so the None is caused by the blacklist, not missing content)
    let doc = r#"<html><head><link rel="canonical" href="https://example.org"/></head><body><article><p>Real body text here.</p></article></body></html>"#;
    assert!(zero(doc, |args| args.output_format = Format::Xml).is_some());
    assert!(
        zero(doc, |args| {
            args.output_format = Format::Xml;
            args.url_blacklist = ["https://example.org".to_owned()].into_iter().collect();
        })
        .is_none()
    );

    // recursion limit
    let mut options = Options { max_tree_size: Some(500), ..Options::default() };
    let page = |paragraph: &str, count: usize| format!("<html><body>{}</body></html>", paragraph.repeat(count));
    let extract = |options: &Options, html: &str| core::extract(html, options, &[], None);
    assert!(extract(&options, &page("<p>abc</p>", 50)).is_some());
    assert!(extract(&options, &page("<p>abc</p>", 501)).is_none());
    options.formatting = true;
    assert!(extract(&options, &page(r##"<p><hi rend="#i">abc</hi></p>"##, 501)).is_none());
    assert!(extract(&options, &page(r##"<p><hi rend="#i">abc</hi></p>"##, 499)).is_some());

    // MAX_TREE_SIZE is read from the config (empty value disables the limit)
    assert_eq!(Options::default().max_tree_size, None);
    let mut config = Config::default();
    config.set("MAX_TREE_SIZE", "500");
    assert_eq!(Options::with_config(config.clone()).max_tree_size, Some(500));
    let with_config = |html: &str| common::extract(html, |args| args.config = Some(config.clone()));
    assert!(with_config(&page("<p>abc</p>", 501)).is_none());
    assert!(with_config(&page("<p>abc</p>", 50)).is_some());

    // HTML lang filter
    // no lang
    assert!(html_lang("<html><body></body></html>", "en", false));
    // text + lang
    let my_p = "<p>In sleep a king, but waking no such matter.</p>";
    let lang_page = |lang: &str| format!(r#"<html lang="{lang}"><body>{}</body></html>"#, my_p.repeat(50));
    let filtered_page = |lang: &str, fast: bool, target: &str| {
        common::extract(&lang_page(lang), |args| {
            args.fast = fast;
            args.target_language = Some(target.to_owned());
        })
    };
    if LANGID {
        assert!(filtered_page("en-US", true, "en").is_some());
        assert!(filtered_page("en-US", true, "de").is_none());
        // caught
        assert!(filtered_page("de-DE", false, "de").is_none());
    } else {
        // not caught, HTML tag used
        assert!(filtered_page("de-DE", false, "de").is_some());
    }
    let both = r#"<html lang="de_DE, en_US"><body></body></html>"#;
    assert!(html_lang(both, "de", false));
    assert!(html_lang(both, "en", false));
    assert!(html_lang(both, "de", true));
    assert!(html_lang(both, "en", true));
    let content_language = |lang: &str| {
        format!(r#"<html><head><meta http-equiv="content-language" content="{lang}"></head><body></body></html>"#)
    };
    assert!(html_lang(&content_language("en"), "en", false));
    assert!(!html_lang(&content_language("en"), "de", false));
    assert!(html_lang(&content_language("DE"), "de", false));
    // html lang attribute superseded by og:locale
    let locale = r#"<html lang="en-US"><head><meta property="og:locale" content="de_DE" /></head><body></body></html>"#;
    assert!(html_lang(locale, "de", false));
    assert!(!html_lang(locale, "en", false));
    assert!(!html_lang(r#"<html lang="en"><body></body></html>"#, "it", true));
    assert!(html_lang(r#"<html lang="en"><body></body></html>"#, "it", false));
    assert!(html_lang(locale, "de", false));
    assert!(html_lang(locale, "de", true));
}

#[test]
fn test_html_lang_ignores_region_subtags() {
    // region subtags are not languages: fr-CA is French, not Catalan
    for (declaration, target, expected) in [
        (r#"<meta http-equiv="content-language" content="fr-CA">"#, "fr", true),
        (r#"<meta http-equiv="content-language" content="fr-CA">"#, "ca", false),
        (r#"<meta property="og:locale" content="pt_BR">"#, "br", false),
        (r#"<meta http-equiv="content-language" content="zh-TW, en">"#, "tw", false),
        (r#"<meta http-equiv="content-language" content="zh-TW, en">"#, "en", true),
    ] {
        let page = format!("<html><head>{declaration}</head><body></body></html>");
        assert_eq!(html_lang(&page, target, false), expected, "{declaration} {target}");
    }
}

#[test]
#[cfg(not(feature = "langid"))]
fn test_detectable_languages_without_detector() {
    assert!(detectable_languages().is_none());
}

#[test]
fn test_prune_xpath() {
    let doc = format!("<html><body>{}</body></html>", "<p>abc</p>".repeat(50));
    let doc2 = format!("<html><body><h1>ABC</h1>{}</body></html>", "<p>abc</p>".repeat(50));
    let doc3 = format!("<html><body><h1>ABC</h1><h2>42</h2>{}</body></html>", "<p>abc</p>".repeat(50));
    let doc4 = "<html><body><p>abc</p></body></html><!-- comment -->";
    let pruned = |html: &str, expressions: &[&str]| {
        zero(html, |args| args.prune_xpath = expressions.iter().map(|expression| (*expression).to_owned()).collect())
    };
    assert_eq!(pruned(&doc, &["//p"]).as_deref(), Some(""));
    assert_eq!(pruned(&doc2, &["//p"]).as_deref(), Some("ABC"));
    assert_eq!(pruned(&doc2, &["//p", "//h1"]).as_deref(), Some(""));
    assert_eq!(pruned(&doc3, &["//p", "//h1"]).as_deref(), Some("42"));
    let comment = common::extract(doc4, |args| args.prune_xpath = vec!["//comment()".to_owned()]);
    assert_eq!(comment.as_deref(), Some("abc"));
    // sanity check
    for html in [doc.as_str(), &doc2, &doc3, doc4] {
        assert_ne!(zero(html, |_| {}).as_deref(), Some(""));
    }
}

const LANG_PAGE: &str = "<html lang=\"de\"><body><article><p>How many ages hence shall this our lofty scene be acted over, in states unborn and accents yet unknown!</p></article></body></html>";

#[test]
#[cfg(feature = "langid")]
fn test_detected_language_wins_over_markup() {
    let document = common::bare(LANG_PAGE, |options| {
        *options = Options { format: Format::Python, with_metadata: true, ..Options::with_config(zero_config()) };
    })
    .unwrap();
    assert_eq!(document.language.as_deref(), Some("en"));
}

#[test]
#[cfg(not(feature = "langid"))]
fn test_markup_language_without_detector() {
    let document = common::bare(LANG_PAGE, |options| {
        *options = Options {
            format: Format::Python,
            with_metadata: true,
            lang: Some("en".to_owned()),
            ..Options::with_config(zero_config())
        };
    })
    .unwrap();
    assert_eq!(document.language.as_deref(), Some("de"));
}
