use super::*;

#[test]
fn bylines_become_names() {
    for (byline, names) in [
        ("By Jane Doe and John Smith", Some("Jane Doe; John Smith")),
        ("Words by MARY O'NEIL | Photography by Tom Lee", Some("Mary O'Neil")),
        ("Tom McIlroy Political editor", Some("Tom McIlroy")),
        ("Jane Doe, Senior Reporter, The Daily News", Some("Jane Doe")),
        ("jane doe; John Roe; Jane Doe", Some("Jane Doe; John Roe")),
        ("https://example.com/author/x", None),
        ("María García y José López", Some("María García; José López")),
        ("Anna Bell with Carl Dean", Some("Anna Bell; Carl Dean")),
        ("Ben Grubb; Bengrubb", Some("Ben Grubb")),
        ("@jdoe", None),
        ("Sarah Smith in London and Tom Jones in Paris", Some("Sarah Smith; Tom Jones")),
        ("CITY BEATChris Herde", Some("Chris Herde")),
        ("\\u00c9mile Zola", Some("Émile Zola")),
        ("Dr. Kate Lee, PhD", Some("Dr Kate Lee")),
        // a name another one holds as whole words is the same person, one that only starts alike is not
        ("Smith and John Smith", Some("John Smith")),
        ("Rob Lee and Rob Leeson", Some("Rob Lee; Rob Leeson")),
        ("Emma Row, Emma Rowe", Some("Emma Row; Emma Rowe")),
    ] {
        assert_eq!(normalize_authors(None, byline).as_deref(), names, "{byline}");
    }
    assert_eq!(normalize_authors(Some("Jane Doe"), "John Roe").as_deref(), Some("Jane Doe; John Roe"));
    assert_eq!(normalize_authors(Some(""), "John Roe").as_deref(), Some("John Roe"));
}

#[test]
fn json_ld_gives_the_article_metadata() {
    let schema: Value = serde_json::from_str(
        r##"{"@context": "https://schema.org", "@graph": [
            {"@type": "NewsArticle", "headline": "The headline", "author": [{"@type": "Person", "name": "Jane Doe"}],
             "image": {"@id": "#img"}, "publisher": {"@type": "Organization", "name": "The Daily"}},
            {"@id": "#img", "@type": "ImageObject", "url": "https://example.com/a.jpg"}]}"##,
    )
    .unwrap();
    let mut metadata = Document::default();
    extract_json(&schema, &mut metadata, None, false, &HashSet::new());
    assert_eq!(metadata.title.as_deref(), Some("The headline"));
    assert_eq!(metadata.author.as_deref(), Some("Jane Doe"));
    assert_eq!(metadata.image.as_deref(), Some("https://example.com/a.jpg"));
    assert_eq!(metadata.sitename.as_deref(), Some("The Daily"));
    assert_eq!(metadata.pagetype.as_deref(), Some("newsarticle"));
}

#[test]
fn json_ld_that_does_not_parse_is_read_crudely() {
    let mut metadata = Document::default();
    extract_json_parse_error(
        r#"{"@type":"NewsArticle","author":{"@type":"Person","name":"Jane Doe"},"headline": "A title", oops}"#,
        &mut metadata,
    );
    assert_eq!(metadata.author.as_deref(), Some("Jane Doe"));
    assert_eq!(metadata.title.as_deref(), Some("A title"));
    assert_eq!(metadata.pagetype.as_deref(), Some("newsarticle"));
}

#[test]
fn a_branded_title_is_the_headline_and_a_suffix() {
    let none = HashSet::new();
    assert!(is_branded_headline("The headline | The Daily", "The headline", &none));
    assert!(!is_branded_headline("The headline", "The headline", &none));
    assert!(!is_branded_headline("The headline goes on", "The headline", &none));
}
