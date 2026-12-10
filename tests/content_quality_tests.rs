//! The fork's tests/content_quality_tests.py: publisher metadata and hidden content audits.

mod common;

use common::{metadata, metadata_with_url, metadata_without};
use serde_json::json;

const URL: &str = "https://example.org/story";
const IMAGE: &str = "https://example.org/article.jpg";

#[test]
fn test_author_excludes_embedded_script_and_style_text() {
    let page = concat!(
        r#"<html><body><span class="author">ANI"#,
        "<script>var news_msid = 123; console.log(news_msid);</script>",
        "<style>.byline { display: block; }</style>",
        "</span></body></html>"
    );
    assert_eq!(metadata(page).author.as_deref(), Some("ANI"));
}

#[test]
fn test_author_credit_excludes_review_status_badge() {
    let page = concat!(
        r#"<html><body><div class="article-meta-byline">"#,
        r#"<span class="article-meta-source"><a href="/source">Kennesaw State University</a></span>"#,
        r#"<span class="article-meta-date">Sep 26 2026</span>"#,
        r##"<span class="article-meta-status"><a href="#">Reviewed</a></span>"##,
        "</div></body></html>"
    );
    assert_eq!(metadata(page).author.as_deref(), Some("Kennesaw State University"));
}

#[test]
fn test_author_profile_link_excludes_surrounding_social_navigation() {
    for author in ["Jane Smith", "Daily Cargo News"] {
        let page = format!(
            concat!(
                r#"<html><body><div class="hs-author-avatar"><span>Posted by </span>"#,
                r#"<a class="profile author-link" href="/authors/profile"><strong>{}</strong></a>"#,
                r#"<p><a class="hs-author-social-link" href="">LinkedIn</a> | "#,
                r#"<a href="">Website</a></p></div></body></html>"#
            ),
            author
        );
        assert_eq!(metadata(&page).author.as_deref(), Some(author));
        assert_eq!(metadata_without(&page, &[author]).author, None);
    }
}

#[test]
fn test_article_jsonld_image_without_opengraph() {
    for value in [
        json!(IMAGE),
        json!({"@type": "ImageObject", "url": IMAGE}),
        json!({"contentUrl": IMAGE}),
        json!([null, {"url": IMAGE}]),
    ] {
        let schema = json!({"@context": "https://schema.org", "@type": "BlogPosting", "url": URL, "image": value});
        let page = format!(r#"<html><head><script type="application/ld+json">{schema}</script></head><body/></html>"#);
        assert_eq!(metadata_with_url(&page, URL).image.as_deref(), Some(IMAGE), "{value}");
    }
}

#[test]
fn test_linked_article_image_skips_publisher_logo() {
    let schema = json!({
        "@context": "https://schema.org",
        "@graph": [
            {"@type": "Organization", "logo": {"url": "https://example.org/logo.jpg"}},
            {"@type": "NewsArticle", "mainEntityOfPage": {"@id": URL}, "image": {"@id": "#photo"}},
            {"@type": "ImageObject", "@id": "#photo", "url": IMAGE},
        ],
    });
    let page = format!(r#"<html><head><script type="application/ld+json">{schema}</script></head><body/></html>"#);
    assert_eq!(metadata_with_url(&page, URL).image.as_deref(), Some(IMAGE));
    let page = page.replace("<head>", r#"<head><meta property="og:image" content="https://example.org/og.jpg">"#);
    assert_eq!(metadata_with_url(&page, URL).image.as_deref(), Some("https://example.org/og.jpg"));
}
