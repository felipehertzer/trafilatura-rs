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

// The htmldate fork's tests (felipehertzer/htmldate@7968bae).

fn mock_page(name: &str) -> String {
    let path = format!("{}/tests/data/htmldate/{name}", env!("CARGO_MANIFEST_DIR"));
    String::from_utf8_lossy(&std::fs::read(path).expect("a saved page")).into_owned()
}

fn found(html: &str, params: &DateParams, url: Option<&str>) -> Option<String> {
    date_of(html, params, url)
}

#[test]
fn a_dateline_before_the_headline_dates_a_saved_page() {
    let url = "https://www.ausleisure.com.au/news/club-car-and-pga-of-australia-renew-partnership";
    let html = mock_page("ausleisure.com.au-club-car.html");
    for extensive in [false, true] {
        assert_eq!(found(&html, &DateParams::new(extensive), Some(url)).as_deref(), Some("2026-10-19"));
    }
    let html = mock_page("hertie-school.org.leyen.html");
    let url = "https://www.hertie-school.org/en/debate/detail/content/whats-on-the-cards-for-von-der-leyen/";
    assert_eq!(found(&html, &DateParams::new(false), Some(url)).as_deref(), Some("2019-12-02"));
}

#[test]
fn a_same_day_date_ahead_of_the_clock_keeps_its_century() {
    let base = chrono::NaiveDate::from_ymd_opt(2026, 9, 26).unwrap().and_hms_micro_opt(23, 59, 59, 999_999).unwrap()
        + chrono::Duration::hours(14);
    let date = crate::dateparser::parse_relative_to("27th Sep 26, 6:00am", Some(base)).unwrap();
    assert_eq!(chrono::Datelike::year(&date), 2026);
}

#[test]
fn a_rejected_full_date_gives_no_first_of_its_month() {
    let bounded = DateParams { max_date: Some("2026-09-26".to_owned()), ..DateParams::new(false) };
    for value in ["2026-09-27", "27/09/2026", "27.09.2026"] {
        let html = page(&format!(r#"<meta property="article:published_time" content="{value}"/>"#), "<p>text</p>");
        assert_eq!(found(&html, &bounded, None), None, "{value}");
    }
    // a year and month without a day still give the first of the month
    let html = page("", r#"<p class="date">Issue 08/2026</p><p>text</p>"#);
    let bounded = DateParams { max_date: Some("2026-09-26".to_owned()), ..DateParams::new(true) };
    assert_eq!(found(&html, &bounded, None).as_deref(), Some("2026-08-01"));
}

#[test]
fn a_short_line_beside_the_headline_dates_the_page() {
    let related = r#"<a href="/other"><div>April 6th, 2025</div></a>"#;
    for markup in [
        "<div>October 19th, 2025</div><h1>Title</h1>",
        "<h1>Title</h1><p>19 October 2025 | News</p>",
        // the year in inline markup belongs to the same line
        "<div>October 19th, <span>2025</span></div><h1>Title</h1>",
        "<h1>Title</h1><p>19 October <span>2025</span></p>",
        // a header holding the h1: the date's own element is the line
        "<header><a>Home</a> › <span>19.10.25</span> <h1>Title</h1></header>",
    ] {
        let html = format!("<html><body><main>{markup}<p>text</p>{related}</main></body></html>");
        for extensive in [true, false] {
            assert_eq!(found(&html, &DateParams::new(extensive), None).as_deref(), Some("2025-10-19"), "{markup}");
        }
    }
    // not the first sentence of the text
    let html = "<html><body><h1>Title</h1><p>On March 11, 2020, the World Health Organization declared a pandemic.</p></body></html>";
    assert_eq!(found(html, &DateParams::new(false), None), None);
    // the whole line is measured, not only its text up to inline markup
    let html = "<html><body><h1>Title</h1><p>On March 11, 2020, <em>the World Health Organization</em> declared a pandemic.</p></body></html>";
    assert_eq!(found(html, &DateParams::new(false), None), None);
}

#[test]
fn a_full_timestamp_elsewhere_wins_over_the_line_beside_the_headline() {
    let html = "<html><body><main><div>October 19th, 2025</div><h1>Title</h1><p>text</p><p>Posted 2025-10-19 10:30:00</p></main></body></html>";
    for extensive in [true, false] {
        let params = DateParams { outputformat: Some("%Y-%m-%d %H:%M".to_owned()), ..DateParams::new(extensive) };
        assert_eq!(found(html, &params, None).as_deref(), Some("2025-10-19 10:30"));
    }
}

#[test]
fn a_dated_title_is_read_on_a_page_of_many_headlines() {
    let headlines = "<h1>Headline</h1><p>Some text here</p>".repeat(600);
    let html =
        format!("<html><head><title>Storm hits coast, 19 October 2025</title></head><body>{headlines}</body></html>");
    assert_eq!(found(&html, &DateParams::new(false), None).as_deref(), Some("2025-10-19"));
}

const STORY: &str = "https://example.org/story";

fn script(value: &serde_json::Value) -> String {
    format!(r#"<script type="application/ld+json">{value}</script>"#)
}

fn timestamp(content: &str, change: impl FnOnce(&mut DateParams)) -> Option<String> {
    let mut params =
        DateParams { preserve_timestamp: true, max_date: Some("2026-09-27".to_owned()), ..DateParams::new(true) };
    change(&mut params);
    found(&format!("<html><head>{content}</head><body/></html>"), &params, Some(STORY))
}

fn preserved(content: &str) -> Option<String> {
    timestamp(content, |_| {})
}

fn has_time(value: Option<String>) -> bool {
    value.unwrap_or_default().contains('T')
}

#[test]
fn an_explicit_timestamp_keeps_its_precision_and_offset() {
    for value in ["2026-09-26T22:00:00+00:00", "2026-09-26T22:01:02.123000+10:00", "2026-09-26T22:00:00"] {
        let content = format!(r#"<meta property="article:published_time" content="{value}">"#);
        assert_eq!(preserved(&content).as_deref(), Some(value));
        assert_eq!(timestamp(&content, |params| params.preserve_timestamp = false).as_deref(), Some("2026-09-26"));
    }
}

#[test]
fn related_stories_and_live_updates_give_no_timestamp() {
    let content = script(&serde_json::json!({"@graph": [
        {"@type": "NewsArticle", "url": "https://example.org/related", "datePublished": "2020-01-01T00:00:00Z"},
        {"@type": "NewsArticle", "mainEntityOfPage": {"@id": STORY}, "datePublished": "2026-09-26T22:00:00Z",
         "liveBlogUpdate": {"@type": "BlogPosting", "datePublished": "2026-09-27T01:00:00Z"}},
    ]}));
    assert_eq!(preserved(&content).as_deref(), Some("2026-09-26T22:00:00+00:00"));
}

#[test]
fn the_canonical_main_entity_with_a_list_of_types_counts() {
    let content = r#"<link rel="canonical" href="/canonical">"#.to_owned()
        + &script(&serde_json::json!({"@type": "WebPage", "mainEntity": {
            "@type": ["Thing", "https://schema.org/NewsArticle"], "url": {"url": "/canonical"},
            "datePublished": "2026-09-26T22:00:00Z"}}));
    assert_eq!(preserved(&content).as_deref(), Some("2026-09-26T22:00:00+00:00"));
}

#[test]
fn the_matched_article_comes_before_an_anonymous_one() {
    let content = script(&serde_json::json!([
        {"@type": "Article", "datePublished": "2020-01-01T00:00:00Z"},
        {"@type": "Article", "@id": format!("{STORY}#article"), "datePublished": "2026-09-26T22:00:00Z"},
    ]));
    assert_eq!(preserved(&content).as_deref(), Some("2026-09-26T22:00:00+00:00"));
}

#[test]
fn two_anonymous_articles_give_no_time() {
    let content = script(&serde_json::json!([
        {"@type": "Article", "datePublished": "2020-01-01T00:00:00Z"},
        {"@type": "Article", "datePublished": "2021-01-01T00:00:00Z"},
    ]));
    assert!(!has_time(preserved(&content)));
}

#[test]
fn a_bad_candidate_does_not_hide_a_valid_timestamp() {
    for invalid in ["2026-09-26", "badT25:77", "2026-99-99T00:00:00Z", "2099-01-01T00:00:00Z", "1800-01-01T00:00:00Z"] {
        let content = format!(
            r#"<meta property="article:published_time" content="{invalid}"><time itemprop="datePublished" datetime="2026-09-26T22:00:00Z"></time>"#
        );
        assert_eq!(preserved(&content).as_deref(), Some("2026-09-26T22:00:00+00:00"), "{invalid}");
    }
}

#[test]
fn the_bounds_apply_and_a_date_alone_stays_a_date() {
    let content = r#"<meta itemprop="datePublished" content="2026-09-26T22:00:00Z">"#;
    assert_eq!(timestamp(content, |params| params.min_date = Some("2026-09-27".to_owned())), None);
    assert_eq!(preserved(r#"<meta itemprop="datePublished" content="2026-09-26">"#).as_deref(), Some("2026-09-26"));
}

#[test]
fn a_modification_time_needs_asking_for() {
    let content = r#"<meta property="article:modified_time" content="2026-09-26T22:00:00Z">"#;
    assert!(!has_time(preserved(content)));
    assert_eq!(timestamp(content, |params| params.original_date = false).as_deref(), Some("2026-09-26T22:00:00+00:00"));
}

#[test]
fn an_offset_in_json_ld_comes_before_a_naive_meta_timestamp() {
    let content = r#"<meta property="article:published_time" content="2026-09-26T06:00:00">"#.to_owned()
        + &script(
            &serde_json::json!({"@type": "NewsArticle", "url": STORY, "datePublished": "2026-09-26T06:00:00+10:00"}),
        );
    assert_eq!(preserved(&content).as_deref(), Some("2026-09-26T06:00:00+10:00"));
}

#[test]
fn publication_meta_variants_count() {
    for tag in [
        r#"<meta property="og:article:published_time" content="2026-09-27T03:00:00Z">"#,
        r#"<meta name="article:published_time" content="2026-09-27T03:00:00Z">"#,
        r#"<meta name="parsely-pub-date" content="2026-09-27T03:00:00Z">"#,
    ] {
        assert_eq!(preserved(tag).as_deref(), Some("2026-09-27T03:00:00+00:00"), "{tag}");
    }
    let parsely = r#"<meta name="parsely-pub-date" content="2026-09-27T03:00:00Z">"#;
    assert!(!has_time(timestamp(parsely, |params| params.original_date = false)));
}

#[test]
fn visible_microdata_counts_only_when_it_is_one_value() {
    let one = r#"<span itemprop="datePublished" content="2026-09-27T03:16:00+10:00">27 Sep</span>"#;
    assert_eq!(preserved(one).as_deref(), Some("2026-09-27T03:16:00+10:00"));
    let two = r#"<span itemprop="datePublished" content="2026-09-26T03:16:00Z"></span><span itemprop="datePublished" content="2026-09-20T09:00:00Z"></span>"#;
    assert!(!has_time(preserved(two)));
}

#[test]
fn json_ld_with_trailing_commas_keeps_its_timestamp() {
    let content = format!(
        r#"<script type="application/ld+json">{{"@type": "NewsArticle", "url": "{STORY}", "datePublished": "2026-09-26T18:15:16+00:00",}}</script>"#
    );
    assert_eq!(preserved(&content).as_deref(), Some("2026-09-26T18:15:16+00:00"));
}
