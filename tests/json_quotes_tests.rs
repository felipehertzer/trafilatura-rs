//! The fork's tests/json_quotes_tests.py: JSON quote corruption.
//!
//! `date_config` there bounds the date, which these cases do not read.

mod common;

use common::{metadata_with_url, script};
use serde_json::json;
use trafilatura::json_metadata::normalize_authors;

const URL: &str = "https://example.org/story";

fn metadata(content: &str) -> trafilatura::settings::Document {
    metadata_with_url(&format!("<html><head>{content}</head><body/></html>"), URL)
}

#[test]
fn test_valid_json_author_survives_description_quotes() {
    for description in ["\"Quoted\" news", "&quot;Quoted&quot; news", "News \\u0022 and café"] {
        let content = script(&json!({
            "@context": "https://schema.org",
            "@graph": [{"@type": "NewsArticle", "description": description, "author": {"@type": "Person", "name": "CNA"}}],
        }));
        assert_eq!(metadata(&content).author.as_deref(), Some("CNA"), "{description}");
    }
}

#[test]
fn test_duplicate_apostrophe_spellings_keep_first_display_name() {
    assert_eq!(normalize_authors(None, "James O’Doherty; James O'Doherty").as_deref(), Some("James O’Doherty"));
    assert_eq!(normalize_authors(Some("James O'Doherty"), "James O’Doherty").as_deref(), Some("James O'Doherty"));
    assert_eq!(
        normalize_authors(None, "James O’Doherty; Jane O’Doherty").as_deref(),
        Some("James O’Doherty; Jane O’Doherty")
    );
}

#[test]
fn test_explicit_organization_author() {
    for kind in [
        json!("Organization"),
        json!("organization"),
        json!("https://schema.org/Organization"),
        json!(["Thing", "Organization"]),
    ] {
        let content = script(&json!({
            "@context": "https://schema.org",
            "@type": "NewsArticle",
            "author": {"@type": kind, "name": "Fresh Recipes"},
            "publisher": {"@type": "Organization", "name": "The Publisher"},
        }));
        assert_eq!(metadata(&content).author.as_deref(), Some("Fresh Recipes"), "{kind}");
    }
}

#[test]
fn test_publisher_is_not_inferred_as_author_and_malformed_authors_are_skipped() {
    let content = script(&json!({
        "@context": "https://schema.org",
        "@type": "NewsArticle",
        "author": [null, 42, {"@type": "ImageObject", "name": "Photo"}, {"@type": "Person", "name": "Jane Smith"}],
        "publisher": {"@type": "Organization", "name": "The Publisher"},
    }));
    assert_eq!(metadata(&content).author.as_deref(), Some("Jane Smith"));
    let organization =
        script(&json!({"@context": "https://schema.org", "@type": "Organization", "name": "The Publisher"}));
    assert_eq!(metadata(&organization).author, None);
}
