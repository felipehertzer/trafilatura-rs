use super::*;
use crate::parse::load_html;

fn metadata_of(html: &str, url: Option<&str>) -> Document {
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, html).unwrap();
    extract_metadata_tree(&mut dom, tree, url, &crate::settings::DateParams::new(true), &HashSet::new())
}

#[test]
fn meta_tags_and_opengraph_give_the_metadata() {
    let document = metadata_of(
        r#"<html><head><title>Ignored | Site</title>
        <noscript><img src="https://px.example.com/p.gif"></noscript>
        <meta property="og:title" content="A headline here">
        <meta property="og:image" content="/img/a.jpg">
        <meta property="og:site_name" content="example">
        <meta name="author" content="By Jane Doe">
        <link rel="canonical" href="https://www.example.com/a/b">
        </head><body><p>Text</p><p>More</p></body></html>"#,
        None,
    );
    assert_eq!(document.title.as_deref(), Some("A headline here"));
    assert_eq!(document.author.as_deref(), Some("Jane Doe"));
    assert_eq!(document.url.as_deref(), Some("https://www.example.com/a/b"));
    assert_eq!(document.hostname.as_deref(), Some("example.com"));
    assert_eq!(document.sitename.as_deref(), Some("Example"));
    assert_eq!(document.image.as_deref(), Some("https://www.example.com/img/a.jpg"));
}

#[test]
fn the_page_gives_the_title_and_the_byline() {
    let document = metadata_of(
        r#"<html><head><title>The story of the day - The Daily</title></head><body>
        <h1>The story of the day</h1><p class="byline">By <a href="/author/jane">Jane Doe</a></p>
        <p>First paragraph of the story, long enough to be a sentence.</p></body></html>"#,
        Some("https://thedaily.example.org/story"),
    );
    assert_eq!(document.title.as_deref(), Some("The story of the day"));
    assert_eq!(document.author.as_deref(), Some("Jane Doe"));
    assert_eq!(document.url.as_deref(), Some("https://thedaily.example.org/story"));
}

#[test]
fn site_names_leave_titles() {
    for (title, sitename, hostname, suffixless, sectionless) in [
        (
            "Senate passes the budget bill | CNN Politics",
            "CNN",
            "edition.cnn.com",
            "Senate passes the budget bill | CNN Politics",
            "Senate passes the budget bill",
        ),
        (
            "Article title here - Example News",
            "Example News",
            "example.com",
            "Article title here",
            "Article title here",
        ),
        ("Game Changer | GRAZIA Fashion Editorial", "Grazia", "grazia.co.uk", "Game Changer", "Game Changer"),
        ("Just a headline", "Site", "site.com", "Just a headline", "Just a headline"),
    ] {
        let stripped = strip_site_suffix(title, Some(sitename), Some(hostname));
        assert_eq!(stripped, suffixless, "{title}");
        assert_eq!(strip_site_section(&stripped, Some(sitename), Some(hostname)), sectionless, "{title}");
    }
}

#[test]
fn citation_names_turn_around() {
    assert_eq!(invert_citation_name("Doe, Jane"), "Jane Doe");
    assert_eq!(invert_citation_name("Jane Doe, John Roe"), "Jane Doe, John Roe");
    assert_eq!(invert_citation_name("Doe Smith, Mary Ann"), "Doe Smith, Mary Ann");
}

#[test]
fn blacklisted_authors_go() {
    let blacklist: HashSet<String> = ["jane doe".to_owned()].into();
    assert_eq!(check_authors("Jane Doe; John Roe", &blacklist).as_deref(), Some("John Roe"));
    assert_eq!(check_authors("Jane Doe", &blacklist), None);
}
