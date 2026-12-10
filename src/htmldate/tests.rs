use super::*;
use crate::parse::load_html;

fn date_of(html: &str, params: &DateParams, url: Option<&str>) -> Option<String> {
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, html).expect("a page");
    find_date(&mut dom, tree, params, url)
}

fn params(extensive: bool) -> DateParams {
    DateParams { max_date: Some("2030-01-01".to_owned()), ..DateParams::new(extensive) }
}

fn page(head: &str, body: &str) -> String {
    format!("<html><head>{head}</head><body>{body}</body></html>")
}

#[test]
fn url_comes_first() {
    let html = page("", "<p>Published 2019-03-04</p>");
    assert_eq!(
        date_of(&html, &params(true), Some("https://example.org/2017/09/01/story")).as_deref(),
        Some("2017-09-01")
    );
    let html = page(r#"<link rel="canonical" href="https://example.org/2016/02/03/x"/>"#, "");
    assert_eq!(date_of(&html, &params(true), None).as_deref(), Some("2016-02-03"));
}

#[test]
fn header_original_and_modified() {
    let head = r#"<meta property="article:published_time" content="2020-01-01"/><meta property="article:modified_time" content="2023-05-05"/>"#;
    let html = page(head, "<p>x</p>");
    assert_eq!(date_of(&html, &params(true), None).as_deref(), Some("2020-01-01"));
    let latest = DateParams { original_date: false, ..params(true) };
    assert_eq!(date_of(&html, &latest, None).as_deref(), Some("2023-05-05"));
    let html = page(r#"<meta itemprop="copyrightYear" content="2018"/>"#, "<p>x</p>");
    assert_eq!(date_of(&html, &params(false), None).as_deref(), Some("2018-01-01"));
}

#[test]
fn json_time_and_abbr() {
    let html =
        page(r#"<script type="application/ld+json">{"datePublished": "2021-05-24T10:00:00+02:00"}</script>"#, "");
    assert_eq!(date_of(&html, &params(true), None).as_deref(), Some("2021-05-24"));
    let html = page("", r#"<time datetime="2018-04-05" class="entry-date">x</time>"#);
    assert_eq!(date_of(&html, &params(true), None).as_deref(), Some("2018-04-05"));
    let html = page("", r#"<abbr data-utime="1500000000"></abbr>"#);
    assert_eq!(date_of(&html, &params(true), None).as_deref(), Some("2017-07-14"));
}

#[test]
fn text_and_page_patterns() {
    let html = page("", r#"<div class="byline">Posted on March 5th, 2019 by X</div>"#);
    assert_eq!(date_of(&html, &params(true), None).as_deref(), Some("2019-03-05"));
    let html = page("", "<p>Stand: 1.2.2019, more text here</p>");
    assert_eq!(date_of(&html, &params(true), None).as_deref(), Some("2019-02-01"));
    let html = page("", "<footer>© 2015-2017 Example</footer><p>nothing</p>");
    assert_eq!(date_of(&html, &params(true), None).as_deref(), Some("2017-01-01"));
}

#[test]
fn bounds_and_formats() {
    let html = page(r#"<meta name="date" content="2029-06-01"/>"#, "<p>x</p>");
    let early = DateParams { max_date: Some("2020-01-01".to_owned()), ..DateParams::new(false) };
    assert_eq!(date_of(&html, &early, None), None);
    let formatted = DateParams { outputformat: Some("%d %B %Y".to_owned()), ..params(true) };
    assert_eq!(date_of(&html, &formatted, None).as_deref(), Some("01 June 2029"));
    let broken = DateParams { outputformat: Some("no directive".to_owned()), ..params(true) };
    assert_eq!(date_of(&html, &broken, None), None);
}

#[test]
fn cleaning_stops_at_a_nested_element() {
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, &page("", "<div><video><track></video>a<iframe>x</iframe>b<label>L</label></div>"))
        .expect("a page");
    clean_html(&mut dom, tree, &CLEANING_LIST);
    let body = dom.descendants(tree).into_iter().find(|element| dom.is(*element, "div")).expect("a div");
    assert_eq!(dom.to_markup(body), "<div>a<iframe>x</iframe>b<label>L</label></div>");
}

#[test]
fn month_names() {
    let found = |text: &str| extractors::regex_parse(text).map(|date| date.format("%Y-%m-%d"));
    assert_eq!(found("le 3 mars 2019").as_deref(), Some("2019-03-03"));
    assert_eq!(found("SmithMarch 5, 2019").as_deref(), Some("2019-03-05"));
    assert_eq!(found("Okt 5, 2019").as_deref(), Some("2019-10-05"));
    assert_eq!(found("Monday 5 Foo 2019, 6 Kasım 2019").as_deref(), Some("2019-11-06"));
    assert_eq!(found("nothing 2019"), None);
}
