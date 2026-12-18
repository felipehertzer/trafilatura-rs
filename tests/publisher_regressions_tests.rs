//! The fork's tests/publisher_regressions_tests.py: titles, bylines and bodies from publisher audits.
//!
//! `bare_extraction(..., **kwargs)` is `common::bare` with the keyword options set; readability's
//! `summary()` string is the XML of its article; `lxml.html.fromstring` is `parse::fromstring`.

mod common;

use common::{bare, bare_text, cases, dumps, metadata, metadata_without, string};
use serde_json::{Value, json};
use std::fmt::Write;
use trafilatura::baseline;
use trafilatura::external::wraps_own_extraction;
use trafilatura::htmlprocessing::{
    is_call_to_action, link_text_share, page_link_texts, prune_trailing_calls, prune_unwanted_nodes,
    reveal_hidden_continuation,
};
use trafilatura::json_metadata::normalize_authors;
use trafilatura::justext::extract_paragraphs;
use trafilatura::main_extractor::extract;
use trafilatura::parse::{fromstring, load_html};
use trafilatura::pattern::Pattern;
use trafilatura::readability;
use trafilatura::settings::Options;
use trafilatura::tree::{Dom, Node};
use trafilatura::xpath::XPath;

const FILE: &str = "publisher_regressions_tests";
const PARAGRAPH: &str = "The council confirmed on Saturday that the new bridge will open to traffic next month. ";
const URL: &str = "https://news.example.com/story";

fn page_with(head: &str, body: &str, url: &str) -> String {
    format!(r#"<html><head><link rel="canonical" href="{url}"/>{head}</head><body>{body}</body></html>"#)
}

fn page(head: &str, body: &str) -> String {
    page_with(head, body, URL)
}

fn ld(value: &Value) -> String {
    format!(r#"<script type="application/ld+json">{}</script>"#, dumps(value))
}

fn author(html: &str) -> Option<String> {
    metadata(html).author
}

fn title(html: &str) -> Option<String> {
    metadata(html).title
}

fn norm(byline: &str) -> Option<String> {
    normalize_authors(None, byline)
}

fn p(n: usize) -> String {
    PARAGRAPH.repeat(n)
}

fn tree(dom: &mut Dom, markup: &str) -> Node {
    fromstring(dom, markup).unwrap()
}

#[test]
fn test_jsonld_headline_replaces_branded_meta_title() {
    let mut head =
        r#"<meta property="og:title" content="Storm hits coast | Example News | Local News covering the region">"#
            .to_owned();
    head += &ld(&json!({"@context": "https://schema.org", "@type": "NewsArticle", "headline": "Storm hits coast"}));
    assert_eq!(title(&page(&head, "")).as_deref(), Some("Storm hits coast"));
}

#[test]
fn test_site_name_and_section_suffix_is_removed() {
    let head = r#"<meta property="og:title" content="Senate passes the budget bill | CNN Politics"><meta property="og:site_name" content="CNN">"#;
    assert_eq!(title(&page(head, "")).as_deref(), Some("Senate passes the budget bill"));
    let head = r#"<meta property="og:title" content="Inner Range adds camera support | Example.news - No. 1">"#;
    assert_eq!(
        title(&page_with(head, "", "https://example.news/story")).as_deref(),
        Some("Inner Range adds camera support")
    );
    let head = r#"<meta property="og:title" content="Page Not Found - Three D Radio - South Australia"><meta property="og:site_name" content="Three D Radio">"#;
    assert_eq!(title(&page(head, "")).as_deref(), Some("Page Not Found"));
    let head = r#"<meta property="og:title" content="Python 3.14 - What is new in Python"><meta property="og:site_name" content="Python">"#;
    assert_eq!(title(&page(head, "")).as_deref(), Some("Python 3.14 - What is new in Python"));
}

#[test]
fn test_hostname_suffix_is_removed() {
    let head = r#"<meta property="og:title" content="Apple ships new firmware update - 9to5Mac">"#;
    assert_eq!(
        title(&page_with(head, "", "https://9to5mac.com/story")).as_deref(),
        Some("Apple ships new firmware update")
    );
}

#[test]
fn test_headline_prefix_marks_branding() {
    let head = r#"<meta property="og:title" content="Mayor opens new library | The Express | Regional news">"#;
    assert_eq!(title(&page(head, "<h1>Mayor opens new library</h1>")).as_deref(), Some("Mayor opens new library"));
}

#[test]
fn test_unrelated_trailing_segment_is_kept() {
    let head = r#"<meta property="og:title" content="Taylor Swift announces tour - Love"><meta property="og:site_name" content="Example Music">"#;
    assert_eq!(
        title(&page_with(head, "", "https://examplemusicblog.com/story")).as_deref(),
        Some("Taylor Swift announces tour - Love")
    );
}

#[test]
fn test_story_by_prefix_is_removed() {
    assert_eq!(norm("Story by Reuters").as_deref(), Some("Reuters"));
    assert_eq!(norm("Analysis by Jane Doe").as_deref(), Some("Jane Doe"));
}

#[test]
fn test_visual_credits_are_not_authors() {
    assert_eq!(norm("Jane Doe | Photography by John Roe for WSJ").as_deref(), Some("Jane Doe"));
    assert_eq!(norm("Jane Doe and Illustrations by John Roe").as_deref(), Some("Jane Doe"));
    assert_eq!(norm("Photos by John Roe"), None);
}

#[test]
fn test_meta_coauthors_are_kept_beside_jsonld_person() {
    let mut head = r#"<meta name="author" content="Thomas Grove and Daria Matviichuk">"#.to_owned();
    head += &ld(
        &json!({"@context": "https://schema.org", "@type": "NewsArticle", "author": [{"@type": "Person", "name": "Thomas Grove"}]}),
    );
    assert_eq!(author(&page(&head, "")).as_deref(), Some("Thomas Grove; Daria Matviichuk"));
}

#[test]
fn test_meta_author_kept_without_jsonld_person() {
    let mut head = r#"<meta name="author" content="Jane Doe">"#.to_owned();
    head += &ld(&json!({"@context": "https://schema.org", "@type": "NewsArticle", "headline": "Storm"}));
    assert_eq!(author(&page(&head, "")).as_deref(), Some("Jane Doe"));
}

#[test]
fn test_prefixed_comment_section_is_not_byline_or_body() {
    let body = format!(
        "<article><h1>Storm</h1><p>{}</p><section class=\"sas-comments\"><div><span class=\"sas-comments__author\">John S.</span><p>Join the conversation. Comments are reviewed before posting and I disagree strongly.</p></div></section></article>",
        p(3)
    );
    let result = bare(&page("", &body), |o| o.with_metadata = true).unwrap();
    assert_ne!(result.author.as_deref(), Some("John S"));
    assert!(!result.text.unwrap().contains("Join the conversation"));
}

#[test]
fn test_viafoura_feature_class_on_the_article_wrapper_keeps_the_article() {
    let body = format!(
        "<article><div id=\"content\" class=\"flw-widget-newsletter flw-article-viafoura\"><div id=\"article-body\"><p>{}</p></div><div class=\"viafoura\"><p>Join the conversation. Comments are closed.</p></div><vf-conversations><p>Sign in to comment on this story.</p></vf-conversations></div></article>",
        p(8)
    );
    let text = bare_text(&page("", &body), |o| o.comments = false);
    assert!(text.contains(PARAGRAPH.trim()));
    assert!(!text.contains("Join the conversation"));
    assert!(!text.contains("Sign in to comment"));
}

#[test]
fn test_has_comments_state_class_does_not_drop_article() {
    let body = format!("<article class=\"post has-comments\"><p>{}</p></article>", p(4));
    assert!(bare_text(&page("", &body), |_| ()).contains("new bridge"));
}

#[test]
fn test_linked_sentence_is_kept() {
    let linked = "<p><a href=\"/other\">The Queenslander camp, as reported by this masthead, was holding out hope for close to $1.7 million.</a></p>";
    let body = format!("<article><p>{}</p>{linked}<p>{PARAGRAPH}</p></article>", p(2));
    assert!(bare_text(&page("", &body), |_| ()).contains("holding out hope"));
}

#[test]
fn test_linked_headline_teaser_is_removed() {
    let teaser = "<p><a href=\"/other\">Read the latest live updates on the coastal storm, the road closures and the evacuation centres across the region today here</a></p>";
    let body = format!("<article><p>{}</p>{teaser}</article>", p(3));
    assert!(!bare_text(&page("", &body), |_| ()).contains("latest updates"));
}

#[test]
fn test_split_article_body_is_merged() {
    let body = format!(
        "<article><section class=\"article__body\"><p>{}</p></section><div class=\"ad\">Advertisement</div><section class=\"article__body article__body--bottom\"><p>The other three people were taken to Waitakere Hospital in a stable condition.</p></section></article>",
        p(3)
    );
    assert!(bare_text(&page("", &body), |_| ()).contains("Waitakere Hospital"));
}

#[test]
fn test_template_content_is_not_text() {
    let body = format!("<article><template><p>[category] [title]</p></template><p>{}</p></article>", p(3));
    assert!(!bare_text(&page("", &body), |_| ()).contains("[category]"));
}

#[test]
fn test_malformed_jsonld_nodes_do_not_discard_metadata() {
    let article = json!({
        "@context": "https://schema.org",
        "@type": "NewsArticle",
        "headline": "Storm hits coast",
        "articleSection": null,
        "author": {"@type": "Person", "name": "Jane Doe"},
    });
    let head = ld(&article) + &ld(&json!([[{"@type": "WebPage"}], null, "text"]));
    let found = metadata(&page(&head, ""));
    assert_eq!(found.title.as_deref(), Some("Storm hits coast"));
    assert_eq!(found.author.as_deref(), Some("Jane Doe"));
}

#[test]
fn test_article_sections_accept_only_strings() {
    let article = json!({"@context": "https://schema.org", "@type": "NewsArticle", "headline": "Storm hits coast", "articleSection": ["Weather", null, 3]});
    assert_eq!(metadata(&page(&ld(&article), "")).categories, ["Weather"]);
}

#[test]
fn test_quote_truncated_meta_title_uses_title_element() {
    let head = r#"<title>Mojtaba Khamenei was "pulled from rubble" of hospital: Report</title><meta property="og:title" content="Mojtaba Khamenei was "pulled from rubble" of hospital: Report">"#;
    assert_eq!(
        title(&page(head, "")).as_deref(),
        Some(r#"Mojtaba Khamenei was "pulled from rubble" of hospital: Report"#)
    );
}

#[test]
fn test_complete_meta_title_is_kept() {
    let head = r#"<title>Storm hits coast | Example</title><meta property="og:title" content="Storm hits coast">"#;
    assert_eq!(title(&page(head, "")).as_deref(), Some("Storm hits coast"));
}

#[test]
fn test_all_capitals_bylines_are_title_cased() {
    assert_eq!(
        norm("VANESSA PAIGE CHELVAN; NICOLAS VAUX-MONTAGNY").as_deref(),
        Some("Vanessa Paige Chelvan; Nicolas Vaux-Montagny")
    );
    assert_eq!(norm("AAP").as_deref(), Some("AAP"));
    assert_eq!(norm("Jane McDonald").as_deref(), Some("Jane McDonald"));
}

#[test]
fn test_infinite_scroll_keeps_current_article() {
    let body = format!(
        "<section><div class=\"box-wrap infinite-scroll\"><article class=\"box open\" rel=\"{URL}/\"><h1>Storm</h1><p>{}</p></article><article class=\"box\" rel=\"https://news.example.com/other\"><p>Another story entirely about football results.</p></article></div></section>",
        p(4)
    );
    let text = bare_text(&page_with("", &body, URL), |o| o.url = Some(URL.to_owned()));
    assert!(text.contains("new bridge"));
    assert!(!text.contains("football results"));
}

#[test]
fn test_infinite_scroll_without_permalink_is_still_removed() {
    let body = format!(
        "<article><p>{}</p></article><div class=\"infinite-scroll\"><p>{}</p></div>",
        p(3),
        "Appended story text. ".repeat(20)
    );
    assert!(!bare_text(&page("", &body), |_| ()).contains("Appended story"));
}

/// Readability's summary of a loaded page, as XML.
fn summary(html: &str) -> String {
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, html).unwrap();
    let article = readability::summary(&mut dom, tree);
    dom.to_xml(article)
}

#[test]
fn test_select_options_do_not_steer_readability() {
    let options: String =
        (0..200).map(|i| format!("<option>Country number {i} with a long descriptive name</option>")).collect();
    let html = page("", &format!("<form><select>{options}</select></form><article><p>{}</p></article>", p(6)));
    let summary = summary(&html);
    assert!(summary.contains("new bridge"));
    assert!(!summary.contains("Country number"));
}

#[test]
fn test_viafoura_comment_widgets_are_removed() {
    let body = format!(
        "<article><p>{}</p><div class=\"viafoura\"><vf-conversations><p>You must confirm your public display name before commenting.</p></vf-conversations></div></article>",
        p(4)
    );
    assert!(!bare_text(&page("", &body), |o| o.comments = false).contains("public display name"));
}

#[test]
fn test_hidden_continuation_after_its_control_is_text() {
    let rest = "Residents will be consulted on the final design before construction begins next spring. ";
    let body = format!(
        "<article><div class=\"body\"><div class=\"items\"><p>{}</p><p>{}</p></div><div class=\"more\"><button>Story continues</button></div><div class=\"rest\" style=\"display: none\"><p>{}</p><p>{}</p></div></div></article>",
        p(2),
        p(2),
        rest.repeat(2),
        rest.repeat(2)
    );
    let text = bare_text(&page("", &body), |_| ());
    assert!(text.contains("consulted on the final design"));
    assert!(!text.contains("Story continues"));
}

#[test]
fn test_only_a_continuation_behind_its_control_is_revealed() {
    let prose = format!("<p>{}</p>", p(2));
    let visible = format!("<div class=\"items\">{prose}{prose}</div>");
    let hidden = format!("<div class=\"rest\" style=\"display:none\">{prose}{prose}</div>");
    let cases = [
        (format!("{visible}<div class=\"more\"><button>Continue reading</button></div>{hidden}"), true),
        (format!("{visible}<div class=\"consent\"><p>We use cookies.</p><button>Accept</button></div>{hidden}"), false),
        (format!("{visible}<button>Show</button>{hidden}<div>Related stories</div>"), false),
        (format!("<button>Show</button>{hidden}"), false),
    ];
    for (body, revealed) in cases {
        let mut dom = Dom::new();
        let root = tree(&mut dom, &format!("<html><body><article>{body}</article></body></html>"));
        reveal_hidden_continuation(&mut dom, root);
        let rest = XPath::compiled(".//div[@class='rest']").select(&dom, root)[0];
        assert_eq!(dom.get(rest, "style").is_none(), revealed, "{body}");
    }
}

#[test]
fn test_caption_of_a_figure_left_in_a_paragraph_is_not_text() {
    let image = "<div class=\"media\"><figure class=\"outer\"><p><figure class=\"wp-caption\"><img src=\"a.jpg\"><figcaption>The Disney line was a staple of the catalog. H. Armstrong Roberts/Getty Images</figcaption></figure></p></figure></div>";
    let body = format!("<article>{}</article>", format!("<p>{}</p>{image}", p(2)).repeat(3));
    let text = bare_text(&page("", &body), |_| ());
    assert!(text.contains("new bridge"));
    assert!(!text.contains("Getty Images"));
}

#[test]
fn test_apostrophes_inside_words_are_not_quotes() {
    assert_eq!(norm("From CNN's Dana O'Neil in Atlanta").as_deref(), Some("CNN's Dana O'Neil"));
    assert_eq!(norm("From CNN’s Frank Nunns O’Connell").as_deref(), Some("CNN’s Frank Nunns O’Connell"));
    assert_eq!(norm("Dana 'Dee' O'Neil").as_deref(), Some("Dana O'Neil"));
    assert_eq!(norm("Jim \"Jimbo\" Smith").as_deref(), Some("Jim Smith"));
    assert_eq!(norm("Yoshi(nostalgicfish)").as_deref(), Some("Yoshi"));
}

#[test]
fn test_capitals_label_glued_to_a_name_goes() {
    assert_eq!(norm("CITY BEATChris Herde").as_deref(), Some("Chris Herde"));
    assert_eq!(norm("By CITY BEATChris Herde").as_deref(), Some("Chris Herde"));
    assert_eq!(norm("CNNNeil Connell").as_deref(), Some("Neil Connell"));
    for brand in
        ["TRUCKtalk", "SUPERCentral", "FOXBusiness", "HCLTech", "ACROBiosystems", "IDTechEx", "AJLabs", "RLDatix"]
    {
        assert_eq!(norm(brand).as_deref(), Some(brand));
    }
    for byline in ["CXFocus Editor", "CQUniversity Australia", "USCFootball Staff", "DDNet News Desk"] {
        assert_eq!(norm(byline).as_deref(), Some(byline));
    }
}

#[test]
fn test_site_suffix_after_a_headline_holding_a_separator() {
    let headline = "These earbuds are a top pick for workouts - and they're now $40 off";
    let mut head = format!(
        r#"<meta property="og:title" content="{headline} - ZDNET"><meta property="og:site_name" content="ZDNET">"#
    );
    let url = "https://www.zdnet.com/tech/earbuds-deal/";
    assert_eq!(title(&page_with(&head, "", url)).as_deref(), Some(headline));
    head += &ld(
        &json!({"@context": "https://schema.org", "@type": "NewsArticle", "headline": headline.replace(" - ", " – ")}),
    );
    assert_eq!(title(&page_with(&head, "", url)).as_deref(), Some(headline));
}

#[test]
fn test_site_suffix_naming_the_publisher_without_its_legal_form() {
    let mut head =
        r#"<meta property="og:title" content="Wordy Challenge (18/06/2026) 18/06/2026 - The North Central Review">"#
            .to_owned();
    head += &ld(
        &json!({"@context": "https://schema.org", "@type": "NewsArticle", "publisher": {"@type": "Organization", "name": "The North Central Review Pty Ltd"}}),
    );
    let found = metadata(&page_with(&head, "", "https://ncreview.com.au/2026/06/18/wordy-2026-06-18/"));
    assert_eq!(found.title.as_deref(), Some("Wordy Challenge (18/06/2026) 18/06/2026"));
}

#[test]
fn test_site_prefix_before_the_page_headline() {
    let headline = "Weezer Australia 2027 Tour";
    let head = format!(
        r#"<meta property="og:title" content="scenestr - {headline}"><meta property="og:site_name" content="scenestr">"#
    );
    let url = "https://scenestr.com.au/music/weezer-australia-2027-tour-20261103";
    assert_eq!(title(&page_with(&head, &format!("<h1>{headline}</h1>"), url)).as_deref(), Some(headline));
    let head = r#"<meta property="og:title" content="The Canberra Times | Canberra, ACT"><meta property="og:site_name" content="The Canberra Times">"#;
    let found = title(&page_with(head, "<h1>Local News</h1>", "https://www.canberratimes.com.au/"));
    assert_eq!(found.as_deref(), Some("The Canberra Times | Canberra, ACT"));
}

#[test]
fn test_byline_skips_author_bio_prose_and_category_links() {
    let bio = concat!(
        r#"<div id="author-bio" class="d-flex" itemprop="author"><div class="author-details">"#,
        r#"<h4 class="author-name"> Written by <a href="/staff-writers">Staff Writers</a> </h4>"#,
        r#"<div class="author-about mb-2">Our eclectic team of writers from around Australia – and some beyond.</div>"#,
        "</div></div>"
    );
    let html = page(r#"<meta name="author" content="Staff Writers">"#, &format!("<p>{PARAGRAPH}</p>{bio}"));
    assert_eq!(author(&html).as_deref(), Some("Staff Writers"));
    assert_eq!(metadata_without(&html, &["Staff Writers"]).author, None);
    let byline = concat!(
        r#"<div class="byline">By <span class="author vcard"><a class="url fn n" href="/author/admin/">Mark Atterby</a>"#,
        r#"</span> <span class="cat-links">Posted in <a href="/category/contact-centre/" rel="category tag">"#,
        "Contact Centre &amp; Channels</a></span></div>"
    );
    assert_eq!(author(&page("", &format!("{byline}<p>{PARAGRAPH}</p>"))).as_deref(), Some("Mark Atterby"));
    let box_html = concat!(
        r#"<div class="author-description"><h2 class="author-title">Jane Doe</h2>"#,
        r#"<p class="author-bio">Jane writes about cities and the people who build them.</p></div>"#
    );
    assert_eq!(author(&page("", &format!("<p>{PARAGRAPH}</p>{box_html}"))).as_deref(), Some("Jane Doe"));
}

const STANDFIRST: &str = "The metadata block carries the standfirst of the live coverage for readers. ";

#[test]
fn test_css_module_comment_preview_is_removed() {
    let body = format!(
        concat!(
            r#"<article><section class="_93a09f9fd29a3122-articleMetadata _93a09f9fd29a3122-hasCommentsButton">"#,
            "<p>{}</p></section>",
            r#"<section class="_0a7ca1bb3077d74a-wrapper"><ul class="_0a7ca1bb3077d74a-commentsPreviewList"><li>"#,
            r#"<div class="_0a7ca1bb3077d74a-commentPreview"><div class="_0a7ca1bb3077d74a-commentInfo">"#,
            r#"<span class="_0a7ca1bb3077d74a-commenterName">investmentideas2026</span>"#,
            r#"<span class="_0a7ca1bb3077d74a-commentTimeStamp">2 months ago</span></div>"#,
            "<p>Shame nobody copies either side's policies, they would do more good.</p></div></li></ul></section>",
            "<p>{}</p></article>"
        ),
        STANDFIRST.repeat(3),
        p(4)
    );
    let text = bare_text(&page("", &body), |o| o.comments = false);
    assert!(!text.contains("investmentideas2026"));
    assert!(!text.contains("nobody copies"));
    assert!(text.contains("new bridge will open"));
    assert!(text.contains("standfirst of the live coverage"));
}

#[test]
fn test_css_module_commentary_is_kept() {
    let body = format!(r#"<article><div class="_0a7ca1bb3077d74a-commentary"><p>{}</p></div></article>"#, p(6));
    assert!(bare_text(&page("", &body), |o| o.comments = false).contains("new bridge will open"));
}

#[test]
fn test_furniture_beside_a_one_block_body_stays_out() {
    let story = "Same-store sales fell three per cent, yet operating profit rose thirteen per cent to a record. ";
    let offer = concat!(
        r#"<div id="premium-box" class="premium-box__content"><div class="premium-box">"#,
        "<h3>This content is for Pro subscribers only.</h3><p>Subscribe now to unlock an all-access pass.</p>",
        "<h4>Pro - Monthly</h4><ul><li>Unlimited news access</li><li>Daily Pro content straight to your inbox</li>",
        "<li>Exclusive members only masterclasses</li><li>Weekly careers advice</li></ul>",
        r#"<a href="https://news.example.com/subscription">Subscribe now</a></div></div>"#
    );
    let related: String = (0..5)
        .map(|n| {
            format!(
                r#"<div class="post__item post-{n} category-top-stories"><a href="https://news.example.com/s{n}">Story {n}</a><div>Retailers report a mixed start to the season across the region.</div></div>"#
            )
        })
        .collect();
    let body = format!(
        concat!(
            r#"<article class="post-1 post type-post status-publish hentry">"#,
            r#"<div class="article__meta">By Jane Doe | 5 November 2026</div><div class="row"><div class="col">"#,
            r#"<div class="article__body"><div class="article__text__holder">{}</div></div>{}{}</div></div></article>"#
        ),
        format!("{}\n\n\n", story.repeat(3)).repeat(12),
        offer,
        related
    );
    for fast in [true, false] {
        let text = bare_text(&page("", &body), |o| o.fast = fast);
        assert_eq!(text.matches("operating profit rose thirteen per cent").count(), 36, "fast={fast}");
        assert!(!text.contains("subscribers only"), "fast={fast}");
        assert!(!text.contains("Subscribe now"), "fast={fast}");
        assert!(!text.contains("mixed start to the season"), "fast={fast}");
    }
}

#[test]
fn test_over_pruning_guard_counts_text_taken_by_a_narrower_frame() {
    let box_pruned = |extracted_len: usize| {
        let mut dom = Dom::new();
        let frame = tree(
            &mut dom,
            &format!("<article><div class=\"box\">{}</div>x</article>", "Subscribe now for full access. ".repeat(20)),
        );
        prune_unwanted_nodes(&mut dom, frame, &[XPath::compiled(".//div[@class='box']")], true, extracted_len, false);
        XPath::compiled(".//div[@class='box']").select(&dom, frame).is_empty()
    };
    assert!(!box_pruned(0));
    assert!(box_pruned(5000));
}

#[test]
fn test_a_short_block_taken_before_leaves_the_guard_as_it_was() {
    let body = concat!(
        r#"<article class="post-1 post type-post"><h1>Holidays kick off with gumboot hunt</h1>"#,
        r#"<div class="article__body"><div class="article__text__holder">With school holidays set to kick off tonight.</div></div>"#,
        r#"<div class="share-buttons">Share this: Facebook X LinkedIn</div></article>"#
    );
    let mut dom = Dom::new();
    let root = load_html(&mut dom, &page("", body)).unwrap();
    let (_, text, _) = extract(&mut dom, root, &Options { fast: true, ..Options::default() });
    assert!(text.contains("With school holidays"));
}

#[test]
fn test_byline_details_after_a_comma_describe_the_person() {
    for (byline, expected) in [
        ("Lydia Edwards, Fashion historian, Edith Cowan University", "Lydia Edwards"),
        ("Phillip Makowski, Marketing Director, Dematic Australia", "Phillip Makowski"),
        ("Sean Crawford, Managing Director, North America, SMG", "Sean Crawford"),
        ("Marlow Nickell, Co-founder and CEO, Grocery TV", "Marlow Nickell"),
        ("Chelsea Rae Bourgeois, RDN, LD", "Chelsea Rae Bourgeois"),
        ("Kate Dore, CFP®, EA", "Kate Dore"),
        ("Cynthia Lee, McGill University", "Cynthia Lee"),
        ("Robert Jennings, InnerSelf.com", "Robert Jennings"),
        ("Andrew Whitelaw, Episode 3", "Andrew Whitelaw"),
        ("Santosh Mehrotra <br> \nHigher School of Economics, Moscow", "Santosh Mehrotra"),
    ] {
        assert_eq!(norm(byline).as_deref(), Some(expected), "{byline}");
    }
}

#[test]
fn test_byline_list_and_joined_names_stay() {
    assert_eq!(
        norm("Sanj Patel, Sebastian Bugeja-Drinkell, Gabriel Rojas").as_deref(),
        Some("Sanj Patel; Sebastian Bugeja-Drinkell; Gabriel Rojas")
    );
    assert_eq!(
        norm("Sarah Martin, Chief political correspondent and Paul Karp").as_deref(),
        Some("Sarah Martin; Paul Karp")
    );
    assert_eq!(norm("Jane Doe, Editor, and John Roe").as_deref(), Some("Jane Doe; John Roe"));
    assert_eq!(norm("Jane Doe, Taylah Fellows").as_deref(), Some("Jane Doe; Taylah Fellows"));
}

#[test]
fn test_byline_label_keeps_the_capitals_of_the_name() {
    assert_eq!(norm("Written By: EIN Presswire").as_deref(), Some("EIN Presswire"));
}

#[test]
fn test_a_website_byline_is_no_person() {
    assert_eq!(norm("Australia.so"), None);
    assert_eq!(norm("mirror.co.uk"), None);
    assert_eq!(norm("Jane Doe; cricket.com.au").as_deref(), Some("Jane Doe"));
    assert_eq!(norm("J.R.R. Tolkien").as_deref(), Some("J R R Tolkien"));
    assert_eq!(norm("Dr.Smith").as_deref(), Some("Dr Smith"));
    assert_eq!(norm("g.lynch").as_deref(), Some("G Lynch"));
}

fn story_html() -> String {
    (0..6).map(|n| format!("<p>{PARAGRAPH}Paragraph {n} of the story says more about the bridge works.</p>")).collect()
}

const LAST_WORDS: &str = "Paragraph 5 of the story says more about the bridge works.";

fn story_text(tail: &str, url: &str, fast: bool) -> String {
    let body =
        format!("<article><h1>Bridge opens</h1>{}{tail}</article><footer><p>Contact us</p></footer>", story_html());
    bare_text(&page_with("", &body, url), |o| {
        o.url = Some(url.to_owned());
        o.fast = fast;
    })
}

#[test]
fn test_page_furniture_after_the_story_goes() {
    for (id, params) in cases(FILE, "test_page_furniture_after_the_story_goes") {
        let text = story_text(
            params["tail"].as_str().unwrap(),
            "https://www.example.com/story",
            params["fast"].as_bool().unwrap(),
        );
        assert!(text.ends_with(LAST_WORDS), "{id}: {text}");
    }
}

#[test]
fn test_story_paragraphs_that_link_out_stay() {
    let tags = Pattern::compiled("<[^>]+>");
    for (id, params) in cases(FILE, "test_story_paragraphs_that_link_out_stay") {
        let tail = params["tail"].as_str().unwrap();
        let text = story_text(tail, URL, true);
        let pieces: Vec<&str> = tail.split("</p>").collect();
        let last = pieces[pieces.len() - 2].rsplit("<p>").next().unwrap();
        let last = tags.replace_all(last, "").into_owned();
        assert!(text.ends_with(&last), "{id}: {text}");
    }
}

#[test]
fn test_furniture_holding_half_the_text_stays() {
    let mut dom = Dom::new();
    let root = tree(
        &mut dom,
        r#"<div><p>The bridge opens.</p><p>Follow us on <a href="https://www.facebook.com/examplenews">Facebook</a> for every update on the bridge works, the detours and the opening day.</p></div>"#,
    );
    prune_trailing_calls(&mut dom, root, Some(URL), 0);
    assert_eq!(dom.iter_tags(root, &["p"]).len(), 2);
}

#[test]
fn test_calls_to_action() {
    for (id, params) in cases(FILE, "test_calls_to_action") {
        assert_eq!(
            is_call_to_action(params["target"].as_str().unwrap(), Some("news.example.com")),
            params["call"].as_bool().unwrap(),
            "{id}"
        );
    }
}

#[test]
fn test_a_related_list_inside_the_story_goes_with_its_label() {
    let related = r#"<p><strong>Related stories:</strong></p><ul><li><a href="/one">Council approves the second bridge</a></li><li><a href="/two">Detours start on Monday</a></li></ul>"#;
    let story = story_html();
    let body = format!("<article><h1>Bridge opens</h1>{}{related}{}</article>", &story[..400], &story[400..]);
    let text = bare_text(&page("", &body), |o| o.url = Some(URL.to_owned()));
    assert!(!text.contains("Related stories"));
    assert!(!text.contains("Detours start on Monday"));
    assert!(text.ends_with(LAST_WORDS));
}

const ITEM_PROSE: [&str; 3] = [
    "This texture spray recreates beachy hair without the dry crunchy feeling, and doubles as a light hair powder.",
    "A leave-in conditioning spray that adds moisture, detangles and seals the cuticle after colour, every single day.",
    "This balm melts into the skin with coconut and jojoba oil, and it is the one thing everybody asks to borrow.",
];

fn figure_item(number: usize, prose: &str) -> String {
    format!(
        r#"<div class="subbuzz"><h2 class="subbuzz__title">{number}. Item {number}</h2><figure class="subbuzz__media"><img src="https://img.example.com/{number}.jpg"><div class="subbuzz__figure-footer"><span class="subbuzz__attribution">Example Photos / Getty Images</span><div class="subbuzz__description"><p>{prose}</p><p>Buy it from Example Store for $4{number}.</p></div></div></figure></div>"#
    )
}

fn plain_text(html: &str) -> String {
    bare_text(html, |o| {
        o.comments = false;
        o.with_metadata = false;
    })
}

#[test]
fn test_a_figures_own_prose_is_article_text() {
    let items: String = ITEM_PROSE.iter().enumerate().map(|(n, prose)| figure_item(n + 1, prose)).collect();
    let body = format!(
        r#"<main><article><div class="post_content"><h1>Gifts</h1><p>{}</p>{items}</div></article></main>"#,
        p(2)
    );
    let text = plain_text(&page("", &body));
    for (n, prose) in ITEM_PROSE.iter().enumerate() {
        assert!(text.contains(prose));
        assert!(text.contains(&format!("Buy it from Example Store for $4{}.", n + 1)));
    }
    assert!(!text.contains("Getty Images"));
}

#[test]
fn test_figure_captions_credits_and_quotes_still_go() {
    for (id, params) in cases(FILE, "test_figure_captions_credits_and_quotes_still_go") {
        let figure = params["figure"].as_str().unwrap();
        let body = format!("<article><h1>Bridge</h1><p>{}</p>{figure}<p>{PARAGRAPH}</p></article>", p(3));
        let text = plain_text(&page("", &body));
        for words in ["dusk", "Example Photos", "amazing"] {
            assert!(!text.contains(words), "{id}");
        }
    }
}

const SITE_MENU: &str = concat!(
    r#"<header class="header"><div class="mainNavContainer"><section id="js-more-nav" role="dialog">"#,
    "<div>Browse links</div><p>US residents can opt out of sales of personal data.</p>",
    r#"<ul><li><a href="/press">Press</a></li><li><a href="/rss">RSS</a></li><li><a href="/privacy">Privacy</a></li></ul>"#,
    "<p>© 2026 Example Media, Inc</p></section></div></header>"
);

#[test]
fn test_the_site_menu_is_not_the_body_frame() {
    let body =
        format!("{SITE_MENU}<main><div><p>{PARAGRAPH}</p><p>Residents can cross on foot from Monday.</p></div></main>");
    let text = plain_text(&page("", &body));
    assert!(text.contains(PARAGRAPH.trim()));
    assert!(!text.contains("opt out"));
    assert!(!text.contains("Example Media"));
}

#[test]
fn test_a_header_holding_the_page_is_no_chrome() {
    for (id, params) in cases(FILE, "test_a_header_holding_the_page_is_no_chrome") {
        let text = plain_text(&page("", params["body"].as_str().unwrap()));
        assert!(text.contains(PARAGRAPH.trim()), "{id}");
    }
}

const STORY_SENTENCES: [&str; 3] = [
    "NEW YORK, New York - U.S. stock markets were again sold off on Tuesday as the ceasefire deadline loomed.",
    "The technology-heavy NASDAQ Composite led declines among the major U.S. benchmarks, falling 144 points.",
    "The Dow Jones Industrial Average also suffered a triple-digit loss, shedding 292 points to close lower.",
];

fn masthead(between: &str, tail_inside: &str) -> String {
    let markets = ["Tokyo", "Sydney", "Frankfurt", "London", "Paris", "Toronto", "Sao Paulo", "Mumbai", "Seoul"];
    let story: String = STORY_SENTENCES.iter().map(|sentence| format!("<p><span>{sentence}</span></p>")).collect::<String>()
        + &markets
            .iter()
            .enumerate()
            .map(|(index, market)| {
                format!(
                    "<p>In {market}, the benchmark index moved {}.{index} percent as investors weighed the outlook for interest rates, energy prices and the {market} currency over the coming {} weeks.</p>",
                    index + 1,
                    index + 2
                )
            })
            .collect::<String>();
    page(
        "",
        &format!(
            concat!(
                r#"<div class="wrapper"><div class="container"><div class="left-section single">"#,
                r#"<div class="world-new-section"><div class="banner-section"><h2>Stocks slide</h2><p>Lola<br>22 Apr 2026</p>"#,
                r#"<div class="banner-text"><div>{}{}{}</div></div></div></div>"#,
                r##"<div class="row collapse share-section"><div class="share"><h5><a href="#">Share article:</a></h5></div></div>"##,
                r#"<div id="taboola-below-article-thumbnails"></div>"#,
                r##"<div class="row collapse subscribe"><div class="subscribe-section"><h5><a href="#">Subscribe and Follow</a></h5>"##,
                "<p>Get a daily dose of Example Sun news through our daily email, its complimentary and keeps you fully up ",
                r#"to date with world and business news as well.</p><form><input type="text" name="email">"#,
                "<button>Subscribe Now</button></form></div></div>",
                r##"<div class="row collapse news-releases"><div class="news-releases-text"><h4><a href="#">News RELEASES</a></h4>"##,
                "<p>Publish news of your business, community or sports group by submitting a news release to Example Sun.</p>",
                r#"<a href="/news-releases" class="more-info">More Information</a></div></div>"#,
                "</div></div></div>"
            ),
            story, between, tail_inside
        ),
    )
}

#[test]
fn test_promos_after_the_end_of_a_recovered_story_go() {
    let text = plain_text(&masthead("", ""));
    for sentence in STORY_SENTENCES {
        assert!(text.contains(sentence));
    }
    assert!(!text.contains("daily dose"));
    assert!(!text.contains("news release"));
}

#[test]
fn test_story_text_after_an_inline_share_row_stays() {
    let inline = r##"<div class="share-inline"><a href="#">Share</a></div>"##;
    let last = "Wall Street closed the session lower for a second straight day, traders said in New York on Tuesday.";
    let text = bare_text(&masthead(inline, &format!("<p>{last}</p>")), |o| o.comments = false);
    assert!(text.contains(last));
}

const SHARE_BAR: &str = concat!(
    r#"<div class="share-bar-bottom_shareBottom"><h3 class="share-bar-bottom_shareCta">Share This Quiz</h3>"#,
    r#"<div role="group" aria-label="Share"><ul><li><a href="https://bsky.app/intent/compose?text=Quiz">Bluesky</a></li>"#,
    r#"<li><a href="https://www.reddit.com/submit?url=https%3A%2F%2Fnews.example.com%2Fquiz">Reddit</a></li>"#,
    r#"<li><a href="https://www.pinterest.com/pin/create/button/?url=x">Pinterest</a></li>"#,
    r#"<li><a href="https://t.me/share/url?url=x">Telegram</a></li></ul></div></div>"#
);

#[test]
fn test_a_share_bar_goes_with_its_label_in_the_baseline() {
    let body =
        format!("<article><p>{PARAGRAPH}</p><p>How many of these idioms can you finish?</p>{SHARE_BAR}</article>");
    let (_, _, text, _) = baseline(page("", &body));
    assert!(text.contains("How many of these idioms"));
    for words in ["Share This Quiz", "Bluesky", "Reddit", "Pinterest", "Telegram"] {
        assert!(!text.contains(words), "{words}");
    }
}

#[test]
fn test_a_sentence_holding_a_share_link_stays_in_the_baseline() {
    let sentence = "Readers can send the council their questions about the bridge through the form below";
    let body = format!(
        r#"<article><p>{PARAGRAPH}</p><p>{sentence} or <a href="https://t.me/share/url?url=x">Telegram</a>.</p></article>"#
    );
    assert!(baseline(page("", &body)).2.contains(sentence));
}

fn column(story_wrapper: &str, extra: &str) -> String {
    let story: String = [
        "Gran Tierra Energy today announced an operational and financial update for the quarter.",
        "The Charapa Norte-1 well is producing at an average rate of 1,188 barrels of oil per day.",
        "The Rose-1 well in Colombia is producing at an average rate of 305 barrels of oil per day.",
        "The company bought back 15 million shares of common stock for 20 million dollars.",
        "Exploration in the Oriente Basin of Ecuador produced oil from four independent prospects.",
    ]
    .iter()
    .map(|sentence| {
        format!("<p>{sentence} The company said drilling continues through the quarter at its flagship project.</p>")
    })
    .collect();
    page(
        "",
        &format!(
            concat!(
                r#"<div class="main v-sep">"#,
                r#"<div class="topbar"><ul><li><span>WORLD EDITION</span></li><li>Australia</li><li>North America</li></ul></div>"#,
                r#"<div {}><div class="widget__body clearfix"><p>The transaction would have created the "#,
                "world's second-largest gold miner.</p></div>",
                r#"<div class="widget__body clearfix"><div class="body"><div class="body-description">{}</div></div></div></div>"#,
                r#"<div class="author__modal-wrapper"><p>Giann Liguid is a graduate of Ateneo De Manila University with an AB "#,
                "in Interdisciplinary Studies.</p><p>Learn about our editorial policies.</p></div>",
                r#"<div class="column__right"><div class="innform--press--releases--sidebar"><h3>Latest News</h3>"#,
                "<p>Other company announces another drilling result in Nevada this week.</p></div></div>",
                r#"<div class="alert-wrapper"><div role="dialog" class="alert-popup is-hidden"><h3>Alert Options</h3>"#,
                "<p>No alert set</p></div></div>{}</div>"
            ),
            story_wrapper, story, extra
        ),
    )
}

#[test]
fn test_page_chrome_beside_a_story_named_by_a_discard_token_goes() {
    let text = plain_text(&column(r#"class="widget post-partial""#, ""));
    assert!(text.contains("Charapa Norte-1 well is producing"));
    assert!(text.contains("second-largest gold miner"));
    for chrome in ["WORLD EDITION", "Ateneo De Manila", "editorial policies", "Latest News", "Alert Options"] {
        assert!(!text.contains(chrome), "{chrome}");
    }
}

#[test]
fn test_a_story_wrapper_named_like_chrome_stays() {
    let text = bare_text(&column(r#"class="mb-2 post--socialux""#, ""), |o| o.comments = false);
    assert!(text.contains("Charapa Norte-1 well is producing"));
    assert!(!text.contains("WORLD EDITION"));
}

#[test]
fn test_content_blocks_named_widget_all_stay() {
    let blocks: String = (1..5)
        .map(|n| {
            format!(
                r#"<div class="elementor-widget elementor-widget-text-editor"><p>{PARAGRAPH} Part {n} of the history of the network and its founders, written by the editors.</p></div>"#
            )
        })
        .collect();
    let text = bare_text(&page("", &format!(r#"<div class="main">{blocks}</div>"#)), |o| o.comments = false);
    for n in 1..5 {
        assert!(text.contains(&format!("Part {n} of the history")));
    }
}

#[test]
fn test_the_byline_line_before_a_recovered_story_goes() {
    let text = plain_text(&masthead("", ""));
    assert!(text.starts_with(STORY_SENTENCES[0]), "{text}");
    assert!(!text.contains("22 Apr 2026"));
}

#[test]
fn test_a_standfirst_before_a_recovered_story_stays() {
    let lead = "Wall Street fell for a second day as the ceasefire deadline neared and oil prices climbed again.";
    let html =
        masthead("", "").replace("<p>Lola<br>22 Apr 2026</p>", &format!("<p>Lola<br>22 Apr 2026</p><p>{lead}</p>"));
    assert!(plain_text(&html).contains(lead));
}

const LOCKED: [&str; 3] = [
    "This is not our preferred choice, we do not want this, the president said at his annual news conference.",
    "He said Russia had received a generally positive initial response to security proposals it handed over.",
    "The ball is in their court, they should answer us with something, he said of the talks in Geneva.",
];

const AD: &str =
    "<div><script>googletag.cmd.push(function() { googletag.display('div-gpt-ad-MREC3'); });</script></div>";

fn locked_page(notice: &str) -> String {
    page(
        "",
        &format!(
            concat!(
                r#"<main><article><div class="article-body"><div class="content">"#,
                "<div><p>{}</p></div><div>{}</div>",
                r#"<div id="lockable-1" style="display:none;"><p>{}</p>{}"#,
                r#"<div style="display:none;"><p>{}</p><p>{}</p></div></div>"#,
                "</div></div></article></main>"
            ),
            p(2),
            notice,
            LOCKED[0],
            AD,
            LOCKED[1],
            LOCKED[2]
        ),
    )
}

const HOLD_TIGHT: &str = "<p>Hold tight - we're checking permissions before loading more content</p>";

#[test]
fn test_the_story_behind_a_loading_notice_is_read_whole() {
    let text = plain_text(&locked_page(HOLD_TIGHT));
    for sentence in LOCKED {
        assert!(text.contains(sentence), "{sentence}");
    }
    assert!(!text.contains("Hold tight"));
}

#[test]
fn test_a_hidden_block_behind_a_subscription_link_stays_hidden() {
    let notice = r#"<p>Subscribers only: <a href="/subscribe">subscribe to keep reading</a></p>"#;
    let mut dom = Dom::new();
    let root = tree(&mut dom, &locked_page(notice));
    reveal_hidden_continuation(&mut dom, root);
    let locked = XPath::compiled("//div[@id='lockable-1']").select(&dom, root)[0];
    assert_eq!(dom.get(locked, "style"), Some("display:none;"));
    assert!(dom.text_content(root).contains("Subscribers only"));
}

#[test]
fn test_page_chrome_after_the_inner_hidden_part_does_not_keep_it_hidden() {
    // McPherson: div#pianoArticleContentFooter follows #lockable-2 inside #lockable-1
    let short = "FRV said it responded with police after a Triple Zero call.";
    let html = locked_page(HOLD_TIGHT).replace(
        &format!("<p>{}</p></div></div>", LOCKED[2]),
        &format!(r#"<p>{short}</p></div><div id="pianoArticleContentFooter"></div></div>"#),
    );
    assert!(html.contains("pianoArticleContentFooter"));
    let mut dom = Dom::new();
    let root = tree(&mut dom, &html);
    reveal_hidden_continuation(&mut dom, root);
    assert!(XPath::compiled("//*[contains(@style, 'display:none')]").select(&dom, root).is_empty());
    assert!(!dom.text_content(root).contains("Hold tight"));
}

#[test]
fn test_a_story_in_short_paragraphs_behind_a_loading_notice_is_read_whole() {
    // police news: one sentence a paragraph, only one of them over 80 characters
    let short = [
        "Police arrested the 32-year-old in the town centre on Monday afternoon.",
        LOCKED[1],
        "He was bailed to appear at the magistrates court in March next year.",
    ];
    let mut html = locked_page(HOLD_TIGHT);
    for (old, new) in LOCKED.iter().zip(short) {
        html = html.replace(old, new);
    }
    let text = plain_text(&html);
    for sentence in short {
        assert!(text.contains(sentence), "{sentence}");
    }
    assert!(!text.contains("Hold tight"));
}

#[test]
fn test_a_story_behind_a_notice_needs_a_full_sentence_and_more_than_one_paragraph() {
    let notice = "<div><p>Hold tight - we're checking permissions before loading more content</p></div>";
    let lead = format!("<p>{}</p>", p(2));
    let hidden = |paragraphs: &[&str]| {
        let inner: String = paragraphs.iter().map(|text| format!("<p>{text}</p>")).collect();
        format!("<div class=\"rest\" style=\"display:none\">{inner}</div>")
    };
    let cases = [
        // short lines only: nothing says it is a story
        (hidden(&["Opening hours: 9am to 5pm.", "Closed on public holidays."]), false),
        // one full sentence alone is not a story told in paragraphs
        (hidden(&[LOCKED[0]]), false),
        // a full sentence and a short one
        (hidden(&[LOCKED[0], "He said so on Monday."]), true),
    ];
    for (block, revealed) in cases {
        let mut dom = Dom::new();
        let root = tree(&mut dom, &format!("<html><body><article>{lead}{notice}{block}</article></body></html>"));
        reveal_hidden_continuation(&mut dom, root);
        let rest = XPath::compiled(".//div[@class='rest']").select(&dom, root)[0];
        assert_eq!(dom.get(rest, "style").is_none(), revealed, "{block}");
    }
}

#[test]
fn test_after_a_script_only_prose_shows_a_hidden_part_is_the_story() {
    // React streams parts hidden after the script that moves them: Yahoo's story, APDR's subscription box
    let streamed = |paragraphs: &[&str]| {
        let inner: String = paragraphs.iter().map(|text| format!("<p>{text}</p>")).collect();
        let body = format!(
            r#"<p>{}</p><script>$RC("B:1","S:1")</script><div class="rest" hidden id="S:2">{inner}</div>"#,
            p(2)
        );
        let mut dom = Dom::new();
        let root = tree(&mut dom, &format!("<html><body><article>{body}</article></body></html>"));
        reveal_hidden_continuation(&mut dom, root);
        let rest = XPath::compiled(".//div[@class='rest']").select(&dom, root)[0];
        dom.get(rest, "hidden").is_none()
    };
    assert!(streamed(&[LOCKED[0], LOCKED[1]]));
    assert!(!streamed(&[LOCKED[0], "Subscribe to the Daily Bulletin.", "Free aviation news and analysis."]));
}

fn newsletter_modal() -> String {
    let labels: String = ["Weekly", "Daily", "Funny", "Animals", "Politics"]
        .iter()
        .map(|name| {
            format!(
                r#"<label class="category-option"><input type="checkbox" name="category[]"><div><span class="info">{name} The week's finest content carefully selected to bring you the best articles directly, once per week.</span></div></label>"#
            )
        })
        .collect();
    format!(
        r#"<div id="more-categories-modal" class="modal fade" role="dialog"><div class="modal-dialog" role="document">{labels}</div></div>"#
    )
}

fn story_block() -> String {
    STORY_SENTENCES.iter().map(|sentence| format!("<p>{} {sentence}</p>", LOCKED.join(" "))).collect()
}

#[test]
fn test_justext_leaves_a_dialog_out() {
    let mut dom = Dom::new();
    let root = tree(&mut dom, &format!("<html><body>{}<div>{}</div></body></html>", newsletter_modal(), story_block()));
    let texts: Vec<String> = extract_paragraphs(&mut dom, root).into_iter().map(|(text, ..)| text).collect();
    let joined = texts.join(" ");
    assert!(!joined.contains("finest content"));
    assert!(joined.contains("annual news conference"));
}

#[test]
fn test_recall_recovery_leaves_the_site_menu_out() {
    let menu = concat!(
        r#"<header class="header"><div class="mainNavContainer"><div class="ccpaCopy">US residents can opt out of "#,
        "sales of personal data.</div><div>Browse links</div><div>Press</div><div>Privacy</div></div></header>"
    );
    let body = format!(r#"{menu}<main><div class="post"><p>How many of these songs do you know?</p></div></main>"#);
    assert!(!plain_text(&page("", &body)).contains("opt out"));
}

#[test]
fn test_a_list_item_with_its_share_button_keeps_its_title_in_the_baseline() {
    let item = concat!(
        r#"<div class="subbuzz"><h2>1. Raya and the Last Dragon</h2><figure><img src="https://img.example.com/1.jpg">"#,
        r#"</figure><div class="share"><a href="https://bsky.app/intent/compose?text=x">Bluesky</a></div></div>"#
    );
    let (_, _, text, _) = baseline(page("", &format!("<article><p>{PARAGRAPH}</p>{item}</article>")));
    assert!(text.contains("Raya and the Last Dragon"));
}

#[test]
fn test_a_short_last_part_hidden_again_inside_the_story_is_read() {
    let signature = "Louis Cook | Numurkah";
    let inner = format!(r#"<div style="display:none;"><p>{}</p><p>{signature}</p></div>"#, LOCKED[2]);
    let html = locked_page(HOLD_TIGHT)
        .replace(&format!(r#"<div style="display:none;"><p>{}</p><p>{}</p></div>"#, LOCKED[1], LOCKED[2]), &inner);
    let text = plain_text(&html);
    assert!(text.contains(LOCKED[2]));
    assert!(text.contains(signature));
}

const GUIDE_TOWNS: [&str; 6] = ["Patagonia", "Terlingua", "Taos", "Gunnison", "Escalante", "Cottonwood"];

fn guide_paragraph(day: usize, town: &str) -> String {
    format!(
        "Day {day} starts in {town}, a quiet ranching town where the road follows an old rail line past dry creeks, mesquite flats and a bar in {town} that still opens on weekends for the few travellers who stop. "
    )
}

fn guide_item(day: usize, town: &str, trail: usize) -> String {
    format!(
        "Hikers leaving {town} on day {day} reach summit trail number {trail} and its old fire lookout after a steady climb of {} hours, with views across three ranges toward the border. ",
        trail + 3
    )
}

#[test]
fn test_headings_and_lists_between_recovered_paragraphs_stay() {
    let stops: String = GUIDE_TOWNS
        .iter()
        .enumerate()
        .map(|(index, town)| {
            let day = index + 1;
            let items: String = (0..3).map(|trail| format!("<li>{}</li>", guide_item(day, town, trail))).collect();
            format!(
                "<h2>{day}. Route: to {town}</h2><h3>Distance: {} miles</h3><p>{}</p><h3>Adventures in {town}</h3><ul>{items}</ul>",
                day * 90,
                guide_paragraph(day, town)
            )
        })
        .collect();
    let body = format!(
        r#"<div class="article-template"><div class="body-content"><div>Published November 2, 2022 05:00AM</div></div><div class="o-wrap"><p>Heading into the desert at dusk (Photo: Example/Agency)</p><p>{}</p>{stops}</div></div>"#,
        guide_paragraph(0, "Tucson")
    );
    let text = plain_text(&page("", &body));
    assert!(text.contains("Route: to Taos"));
    assert!(text.contains("summit trail number 2"));
}

fn wrap_check(paragraphs: &[String], algo_html: &str) -> bool {
    let mut dom = Dom::new();
    let own = tree(
        &mut dom,
        &format!("<div>{}</div>", paragraphs.iter().map(|text| format!("<p>{text}</p>")).collect::<String>()),
    );
    let algo = tree(&mut dom, &format!("<div>{algo_html}</div>"));
    let algo_text = dom.text_content(algo);
    let own_len = paragraphs.join(" ").chars().count();
    wraps_own_extraction(&dom, own, algo, &algo_text, own_len, &Options::default())
}

fn guide_paragraphs() -> Vec<String> {
    GUIDE_TOWNS.iter().enumerate().map(|(day, town)| guide_paragraph(day, town)).collect()
}

#[test]
fn test_readability_wrapping_the_own_story_in_chrome_does_not_win() {
    let paragraphs = guide_paragraphs();
    let menu: String = ["World", "Sport", "Travel", "Opinion"]
        .repeat(10)
        .iter()
        .map(|section| format!("<li>{section} news and features</li>"))
        .collect();
    let story: String = paragraphs.iter().map(|paragraph| format!("<p>{paragraph}</p>")).collect();
    assert!(wrap_check(&paragraphs, &format!("<ul>{menu}</ul>{story}<ul>{menu}</ul>")));
}

#[test]
fn test_readability_holding_the_storys_headings_and_lists_between_the_own_paragraphs_wins() {
    let paragraphs = guide_paragraphs();
    let story: String = GUIDE_TOWNS
        .iter()
        .enumerate()
        .zip(&paragraphs)
        .map(|((day, town), paragraph)| {
            let items: String = (0..3).map(|trail| format!("<li>{}</li>", guide_item(day, town, trail))).collect();
            format!("<p>{paragraph}</p><h3>Adventures in {town}</h3><ul>{items}</ul>")
        })
        .collect();
    assert!(!wrap_check(&paragraphs, &story));
}

#[test]
fn test_a_caption_or_two_between_the_own_paragraphs_is_still_a_wrap() {
    let paragraphs = guide_paragraphs();
    let mut story: String = paragraphs[..3].iter().map(|paragraph| format!("<p>{paragraph}</p>")).collect();
    story += "<ul><li>Photo: Example/Agency</li></ul><h4>Advertisement</h4>";
    story += &paragraphs[3..].iter().map(|paragraph| format!("<p>{paragraph}</p>")).collect::<String>();
    let menu: String = ["World", "Sport", "Travel"]
        .repeat(12)
        .iter()
        .map(|section| format!("<li>{section} news and features</li>"))
        .collect();
    assert!(wrap_check(&paragraphs, &format!("<ul>{menu}</ul>{story}")));
}

#[test]
fn test_a_quiz_question_and_its_answers_stay_when_the_share_bar_goes_in_the_baseline() {
    let answers: String = ["Fall", "Winter", "Summer", "Spring"]
        .iter()
        .map(|season| format!(r#"<li><label><input type="radio" name="season" value="{season}">{season}</label></li>"#))
        .collect();
    let question =
        format!("<fieldset><legend>And finally, you drink it during...</legend><ul>{answers}</ul></fieldset>");
    let (_, _, text, _) = baseline(page("", &format!("<article><p>{PARAGRAPH}</p>{question}{SHARE_BAR}</article>")));
    assert!(text.contains("you drink it during"));
    assert!(text.contains("Winter"));
    assert!(!text.contains("Share This Quiz"));
}

const VOICE_FM_URL: &str = "https://www.929voice.fm/news/what-it-means-to-be-an-emotionally-available-parent/";
const VOICE_FM_DESK: &str = "92.9 Voice FM Contributors";

fn voice_fm_head() -> String {
    format!(r#"<meta name="author" content="{VOICE_FM_DESK}" />"#)
        + &ld(&json!({
            "@context": "https://schema.org",
            "@graph": [
                {
                    "@type": "Article",
                    "author": {"name": VOICE_FM_DESK, "@id": "https://www.929voice.fm/#/schema/person/ea36ee5d"},
                    "headline": "What It Means to be An Emotionally Available Parent",
                    "keywords": ["Articles", "emotions", "mums at the table", "parenting advice"],
                    "articleSection": ["Parenting"],
                },
                {"@type": "Person", "@id": "https://www.929voice.fm/#/schema/person/ea36ee5d", "name": VOICE_FM_DESK},
            ],
        }))
}

fn voice_fm_story(credit: &str) -> String {
    let tags = [
        ("articles", "Articles"),
        ("emotions", "emotions"),
        ("mums-at-the-table", "mums at the table"),
        ("parenting-advice", "parenting advice"),
    ]
    .iter()
    .map(|(slug, name)| format!(r#"<a href="https://www.929voice.fm/news/tag/{slug}/" rel="tag">{name}</a>"#))
    .collect::<Vec<_>>()
    .join(" &middot; ");
    let byline = format!(
        r#"<p class="byline"><span>9 November 2026</span><span><a href="https://www.929voice.fm/news/category/parenting/" rel="category tag">Parenting</a></span><span>{tags}</span><span class="author vcard">{credit} </span></p>"#
    );
    format!(
        concat!(
            r#"<article class="post type-post status-publish hentry category-parenting tag-articles tag-emotions">"#,
            r#"<section class="article-header"><h1 class="post-heading">What It Means to be An Emotionally Available"#,
            r#" Parent</h1>{}</section><main role="main"><section class="entry-content" itemprop="text">"#,
            r#"<p>By: <a rel="nofollow noopener" href="http://tag/mums-at-the-table">Adriana Wales</a></p>"#,
            "<p>{}</p><p>{}</p></section></main></article>"
        ),
        byline,
        p(3),
        p(3)
    )
}

#[test]
fn test_tag_links_in_the_byline_row_are_no_authors() {
    let html = page_with(&voice_fm_head(), &voice_fm_story(VOICE_FM_DESK), VOICE_FM_URL);
    assert_eq!(author(&html).as_deref(), Some("Adriana Wales"));
    let found = bare(&html, |o| {
        o.url = Some(VOICE_FM_URL.to_owned());
        o.with_metadata = true;
    })
    .unwrap();
    assert_eq!(found.author.as_deref(), Some("Adriana Wales"));
    assert_eq!(author(&page("", &voice_fm_story(VOICE_FM_DESK))).as_deref(), Some(VOICE_FM_DESK));
    assert_eq!(author(&page("", &voice_fm_story("Laura Bennett"))).as_deref(), Some("Laura Bennett"));
}

fn bricks_meta_row(label: &str, value: &str) -> String {
    format!(
        concat!(
            r#"<div class="brxe-block fr-blog-post-delta__meta-wrapper"><div class="brxe-div fr-blog-post-delta__meta--author"#,
            r#" fr-blog-post-delta__meta"><p class="brxe-text-basic fr-blog-post-delta__meta-title">{}</p>"#,
            r#"<div class="brxe-div fr-blog-post-delta__author">{}</div></div><div class="brxe-div"#,
            r#" fr-blog-post-delta__meta--date fr-blog-post-delta__meta"><p class="brxe-text-basic"#,
            r#" fr-blog-post-delta__meta-title">Published on</p><time class="brxe-text-basic fr-blog-post-delta__date""#,
            r#" datetime="November 6, 2026">November 6, 2026</time></div></div>"#
        ),
        label, value
    )
}

#[test]
fn test_a_meta_items_label_without_its_value_is_no_author() {
    let widget = r#"<div data-script-id="aoyhxx" class="brxe-post-reading-time" data-suffix=" minutes" data-calculation-method="words" data-wpm="200"></div>"#;
    let story = format!("<h1>Strong Until I Wasn't</h1>{}<p>{}</p>", bricks_meta_row("Reading time", widget), p(3));
    assert_eq!(author(&page("", &story)), None);
    let story = format!("<h1>Strong Until I Wasn't</h1>{}<p>{}</p>", bricks_meta_row("Written by", "Jane Doe"), p(3));
    assert_eq!(author(&page("", &story)).as_deref(), Some("Jane Doe"));
}

#[test]
fn test_a_stations_frequency_stays_in_its_credit() {
    assert_eq!(norm("Life 105.1 Contributors").as_deref(), Some("Life 105.1 Contributors"));
    assert_eq!(
        author(&page("", &voice_fm_story("Life 105.1 Contributors"))).as_deref(),
        Some("Life 105.1 Contributors")
    );
    assert_eq!(norm("92.9 Voice FM Contributors").as_deref(), Some("92.9 Voice FM Contributors"));
    assert_eq!(norm("Ross Guest 1 October 2025 22 1").as_deref(), Some("Ross Guest"));
    assert_eq!(norm("von Ulrike 18.10.2019 16:06 Uhr").as_deref(), Some("Ulrike"));
    assert_eq!(norm("Jane Doe 2.30pm").as_deref(), Some("Jane Doe"));
    assert_eq!(norm("Sunrise The Nightly 2 Min Read Updated Comments").as_deref(), Some("Sunrise The Nightly"));
}

#[test]
fn test_a_tag_link_inside_the_author_element_stays_the_byline() {
    let byline = concat!(
        r#"<div class="tdb-author-name-wrap"><span class="tdb-author-by">Por</span> <a class="tdb-author-name""#,
        r#" href="https://www.elpais.cr/author/csalazar/"><a href="https://www.elpais.cr/byline/elpais-cr/" rel="tag">"#,
        "Elpais.cr</a></a></div>"
    );
    assert_eq!(author(&page("", &format!("{byline}<p>{PARAGRAPH}</p>"))).as_deref(), Some("Elpais cr"));
    let byline = r#"<p class="byline">By <a href="/tag/jane-doe/" rel="author tag">Jane Doe</a></p>"#;
    assert_eq!(author(&page("", &format!("{byline}<p>{PARAGRAPH}</p>"))).as_deref(), Some("Jane Doe"));
    let byline = r#"<p class="byline">By <span class="author vcard"><a href="/writer/jane-doe/" rel="tag">Jane Doe</a></span></p>"#;
    assert_eq!(author(&page("", &format!("{byline}<p>{PARAGRAPH}</p>"))).as_deref(), Some("Jane Doe"));
}

fn story(credit_html: &str, head: &str, headline: &str, tag: &str) -> String {
    page(head, &format!("<{tag}>{headline}</{tag}>{credit_html}<p>{}</p>", p(3)))
}

const DORSET: &str = "New Council to take Dorset out of neutral";

#[test]
fn test_the_credit_a_story_opens_with_names_its_writer() {
    let desk = r#"<meta name="author" content="Production North-Eastern Advertiser">"#;
    assert_eq!(
        author(&story("<p><strong>By Rachel Williams</strong></p>", desk, DORSET, "h1")).as_deref(),
        Some("Rachel Williams")
    );
    let desk_block =
        r#"<div class="author">Production North-Eastern Advertiser</div><p><strong>By Rachel Williams</strong></p>"#;
    let found = metadata_without(&story(desk_block, "", DORSET, "h1"), &["Production North-Eastern Advertiser"]);
    assert_eq!(found.author.as_deref(), Some("Rachel Williams"));
    let head = r#"<meta property="og:title" content="CFTC allows single-stock perpetual futures to begin trading">"#;
    let headline = "CFTC allows single-stock perpetual futures to begin trading";
    let credit = "<p>Anabelle Colaco <br>09 Nov 2026, 04:06 GMT+10 </p>";
    assert_eq!(author(&story(credit, head, headline, "h2")).as_deref(), Some("Anabelle Colaco"));
    let marked = r#"<p class="byline">Jane Doe</p><p>By John Roe</p>"#;
    assert_eq!(author(&story(marked, "", DORSET, "h1")).as_deref(), Some("Jane Doe"));
    let both = r#"<meta name="author" content="Natalie Musumeci, Stephen Council">"#;
    let found = author(&story(r#"<p>By <a href="/author/nm">Natalie Musumeci</a></p>"#, both, DORSET, "h1"));
    assert_eq!(found.as_deref(), Some("Natalie Musumeci; Stephen Council"));
}

#[test]
fn test_no_credit_from_labels_brands_or_story_text() {
    let head = r#"<meta property="og:title" content="Packers host Eagles at Lambeau Field">"#;
    let credit = "<p>Packers <br>06 Nov 2025, 02:37 GMT+10 </p>";
    assert_eq!(author(&story(credit, head, "Packers host Eagles at Lambeau Field", "h2")), None);
    assert_eq!(author(&story("<p>Ort Saarbrücken<br>Datum 28.01.2022</p>", "", DORSET, "h1")), None);
    let empty = r#"<p><span class="author-leading">By</span> <a href="https://pakmag.com.au/gift-guide/#respond">No Comments</a></p>"#;
    assert_eq!(author(&story(empty, "", DORSET, "h1")), None);
    let handle = r#"<p>By <a href="/users/elanii">Elanii</a> Community Contributor</p>"#;
    assert_eq!(author(&story(handle, "", DORSET, "h1")), None);
    let late = format!("<p>{PARAGRAPH}</p><p>By John Roe</p>");
    assert_eq!(author(&story(&late, "", DORSET, "h1")), None);
}

#[test]
fn test_a_teaser_for_another_story_is_no_byline() {
    let card = concat!(
        r#"<div class="jsx-2373710916 root with-byline"><div class="teaser"><div class="teaser-content">"#,
        r#"<span class="teaser-keyword"><span class="keyword-text"><span>Digital Editions</span></span></span>"#,
        r#"<h3 class="teaser-title"><a href="/digital-editions/wangaratta-chronicle-friday-6-november-2026-r8pwu5jy">"#,
        "Wangaratta Chronicle, Friday, 6 November, 2026</a></h3></div></div></div>"
    );
    let head = ld(
        &json!({"@context": "https://schema.org", "@type": "NewsArticle", "author": {"@type": "Person", "name": ""}}),
    );
    let headline = r#"<h1 class="article-title">Probus clubs a hive of activity</h1>"#;
    let html = page(&head, &format!("{headline}<p>{}</p><h2>Most popular stories</h2>{card}", p(3)));
    assert_eq!(author(&html), None);
    let card = concat!(
        r#"<a class="teaser-link" href="/news/two-dead"><div class="teaser__container"><h3 class="teaser__title">"#,
        r#"Two dead in crash</h3><div class="teaser__footer"><div class="teaser__author">By Ivy Jensen</div></div></div></a>"#
    );
    assert_eq!(author(&page("", &format!("<h1>Basin issues need resolving</h1><p>{PARAGRAPH}</p>{card}"))), None);
    let card = concat!(
        r#"<a class="dmc-card" href="/2026/11/court-learns"><div class="entry-meta"><span class="entry-title">"#,
        r#"Court learns of wildlife controller actions</span><span class="entry-author">Ashleigh Wyss</span></div></a>"#
    );
    assert_eq!(author(&page("", &format!("<h1>New plan to tackle Colac carp</h1><p>{PARAGRAPH}</p>{card}"))), None);
    let box_html =
        r#"<div class="author-box"><h4 class="author-name"><a href="/author/jane-doe">Jane Doe</a></h4></div>"#;
    assert_eq!(
        author(&page("", &format!("<h1>Basin issues need resolving</h1><p>{PARAGRAPH}</p>{box_html}"))).as_deref(),
        Some("Jane Doe")
    );
}

#[test]
fn test_a_wrapper_holding_the_headline_is_read_for_the_byline() {
    let story_html = concat!(
        r#"<div class="gh-post-page--with-sidebar"><article><header><h1>Derby Day in the Country</h1>"#,
        r#"<p class="gh-post-page__excerpt">A strong breeze swept across the racecourse on Saturday.</p>"#,
        r#"<div class="gh-post-page__author-name"><span>by</span> <a href="/author/blake/">Blake Lee</a></div></header>"#,
        "<p>Only for paid members</p></article></div>"
    );
    let cards = concat!(
        r#"<section><h2>Read More</h2><div class="gh-post-info__author-wrapper"><span>by</span> "#,
        r#"<a href="/author/buloke-times/" class="gh-post-info__author-link">Buloke Times</a></div></section>"#
    );
    assert_eq!(author(&page("", &format!("{story_html}{cards}"))).as_deref(), Some("Blake Lee"));
    let head = ld(
        &json!({"@context": "https://schema.org", "@type": "Article", "author": {"@type": "Person", "name": "Blake Lee"}}),
    );
    assert_eq!(author(&page(&head, &format!("{story_html}{cards}"))).as_deref(), Some("Blake Lee"));
}

#[test]
fn test_a_syndicator_or_a_role_after_the_comma_is_no_second_author() {
    assert_eq!(norm("By DEREK OGDEN, MARQUE MOTORING").as_deref(), Some("Derek Ogden"));
    assert_eq!(norm("JENNY GOUGH, year three teacher, Mansfield Primary School").as_deref(), Some("Jenny Gough"));
    assert_eq!(norm("Natalie Musumeci, Stephen Council").as_deref(), Some("Natalie Musumeci; Stephen Council"));
}

#[test]
fn test_the_story_credit_is_read_under_a_headline_inside_a_block_bylines_skip() {
    for (id, params) in cases(FILE, "test_the_story_credit_is_read_under_a_headline_inside_a_block_bylines_skip") {
        let mut head = "<title>Bridge opens next month</title>".to_owned();
        if let Some(meta_author) = params["meta_author"].as_str() {
            let _ = write!(head, r#"<meta name="author" content="{meta_author}">"#);
        }
        let body =
            format!(r#"<div class="title"><h1>Bridge opens next month</h1></div><p>By Jane Doe</p><p>{}</p>"#, p(2));
        assert_eq!(author(&page(&head, &body)).as_deref(), Some("Jane Doe"), "{id}");
    }
}

fn byline_cases(test: &str) {
    for (id, params) in cases(FILE, test) {
        assert_eq!(norm(&string(&params["byline"])).as_deref(), params["author"].as_str(), "{id}");
    }
}

#[test]
fn test_a_name_may_hold_words_that_are_also_function_words() {
    byline_cases("test_a_name_may_hold_words_that_are_also_function_words");
}

#[test]
fn test_a_job_title_is_read_after_the_credit_words() {
    byline_cases("test_a_job_title_is_read_after_the_credit_words");
}

#[test]
fn test_and_inside_a_job_title_credits_no_one_else() {
    byline_cases("test_and_inside_a_job_title_credits_no_one_else");
}

#[test]
fn test_with_joins_two_people_only_before_a_person() {
    byline_cases("test_with_joins_two_people_only_before_a_person");
}

#[test]
fn test_the_credit_under_each_picture_is_no_copyright_notice() {
    let gallery: String = (1..7)
        .map(|n| format!("<h3>#{n}</h3><p>{PARAGRAPH}Picture {n} shows it.</p><p>© Photo: reader{n}</p>"))
        .collect();
    let url = "https://www.example.com/gallery";
    let body = format!(
        "<article><h1>The best bridge pictures</h1>{gallery}<p>© 2026 Example News. All rights reserved.</p></article>"
    );
    for fast in [true, false] {
        let text = bare_text(&page_with("", &body, url), |o| {
            o.url = Some(url.to_owned());
            o.fast = fast;
        });
        assert_eq!(text.matches("© Photo: reader").count(), 6, "fast={fast}");
        assert!(!text.contains("All rights reserved"), "fast={fast}");
    }
}

#[test]
fn test_the_last_lines_stay_when_too_little_would_be_left() {
    let story = "The fairy garden behind the glassblowing studio opened to visitors on Saturday morning. ".repeat(2);
    for (id, params) in cases(FILE, "test_the_last_lines_stay_when_too_little_would_be_left") {
        let mut dom = Dom::new();
        let root =
            tree(&mut dom, &format!("<div><p>{story}</p><p>© 2026 Example News. All rights reserved.</p></div>"));
        prune_trailing_calls(&mut dom, root, Some(URL), params["min_size"].as_u64().unwrap() as usize);
        assert_eq!(dom.iter_tags(root, &["p"]).len() as u64, params["paragraphs"].as_u64().unwrap(), "{id}");
    }
}

#[test]
fn test_a_sentence_under_a_related_label_is_the_storys() {
    let last =
        "The opening is very different from the delays we covered in February, when the works stopped for a month.";
    let tail = concat!(
        r#"<p>Related</p><p><a href="/other-story">Council approves the second bridge</a></p>"#,
        "<p>The opening is very different from the delays ",
        r#"<a href="/delays">we covered in February</a>, when the works stopped for a month.</p>"#
    );
    let text = story_text(tail, URL, true);
    assert!(text.ends_with(last), "{text}");
    assert!(!text.contains("Council approves the second bridge"));
}

#[test]
fn test_what_precedes_a_part_hidden_again_inside_the_story_stays() {
    let between = Pattern::compiled(">([^<>]+)<");
    for (id, params) in cases(FILE, "test_what_precedes_a_part_hidden_again_inside_the_story_stays") {
        let before = params["before"].as_str().unwrap();
        let text = plain_text(&locked_page(HOLD_TIGHT).replace(AD, before));
        for kept in between
            .captures_all(before)
            .into_iter()
            .filter_map(|groups| groups[1].map(|(start, end)| &before[start..end]))
        {
            assert!(text.contains(kept), "{id}: {kept}");
        }
        for sentence in LOCKED {
            assert!(text.contains(sentence), "{id}");
        }
        assert!(!text.contains("Hold tight"), "{id}");
    }
}

#[test]
fn test_a_colon_opens_a_subtitle_not_the_branding() {
    let mut head = r#"<meta property="og:title" content="Coast v. Council: how do they compare?">"#.to_owned();
    head += &ld(&json!({"@context": "https://schema.org", "@type": "NewsArticle", "headline": "Coast v. Council"}));
    assert_eq!(title(&page(&head, "")).as_deref(), Some("Coast v. Council: how do they compare?"));
}

#[test]
fn test_a_title_the_page_shows_whole_is_no_headline_plus_branding() {
    for (id, params) in cases(FILE, "test_a_title_the_page_shows_whole_is_no_headline_plus_branding") {
        let page_title = params["title"].as_str().unwrap();
        let mut head = format!(r#"<meta property="og:title" content="{page_title}">"#);
        head += &ld(&json!({"@context": "https://schema.org", "@type": "NewsArticle", "headline": params["headline"]}));
        assert_eq!(
            title(&page(&head, &format!("<h1>{page_title}</h1>"))).as_deref(),
            params["expected"].as_str(),
            "{id}"
        );
    }
}

// Pages whose extracted text was the text of links to other pages (2026-12 scraper audit)
const HEADLINES: [&str; 6] = [
    "Council approves the new library budget after a long debate",
    "Storm damage bill tops two million dollars across the region",
    "Local team wins the grand final in a thrilling extra-time finish",
    "School holiday programs open for bookings at the community centre",
    "Hospital upgrade enters its final stage with the new wing opening",
    "Farmers welcome the rain but warn the dry spell is not over yet",
];

fn headline_links() -> String {
    HEADLINES.iter().enumerate().map(|(i, text)| format!(r#"<p><a href="/news/story-{i}">{text}</a></p>"#)).collect()
}

#[test]
fn test_link_text_share() {
    let mut dom = Dom::new();
    let root = tree(
        &mut dom,
        &page("", &format!(r##"{}<p><a href="#top">Back to the top of the page</a></p>"##, headline_links())),
    );
    let links = page_link_texts(&dom, root, Some(URL));
    let read_more = format!("Read more: {}", HEADLINES[0]);
    let unspaced = |text: &str| text.chars().filter(|ch| !ch.is_whitespace()).count() as f64;
    let cases: [(Vec<&str>, f64); 4] = [
        (HEADLINES.to_vec(), 1.0),
        (vec![PARAGRAPH], 0.0),
        // a story's own line holding a headline link counts the link only
        (vec![read_more.as_str()], 1.0 - unspaced("Read more:") / unspaced(&read_more)),
        (vec![], 0.0),
    ];
    for (lines, share) in cases {
        assert!((link_text_share(&lines, &links) - share).abs() < 1e-9, "{lines:?}");
    }
    // links to a place on the page, or to the page itself, are not links to other pages
    let links = page_link_texts(&dom, root, Some("https://news.example.com/news/story-0"));
    let texts: Vec<&String> = links.values().flatten().collect();
    assert!(!texts.iter().any(|text| text.as_str() == HEADLINES[0].replace(' ', "")));
    assert!(!texts.iter().any(|text| text.starts_with("Backtothetop")));
}

#[test]
fn test_a_continuation_followed_by_page_chrome_is_revealed() {
    let prose = format!("<p>{}</p>", p(2));
    let hidden = format!("<div class=\"rest\" style=\"display:none\">{prose}{prose}</div>");
    let notice = "<div><p>Hold tight - we're checking permissions before loading more content</p></div>";
    let cases = [
        // McPherson: a style sheet and the article sidebar after the hidden block, inside the same container
        (
            format!("{prose}{notice}{hidden}<style>.x{{}}</style><div class=\"article-page-sidebar\">Most read</div>"),
            true,
        ),
        // a short lead before the notice (a listing's "At a glance:")
        (format!("<p>At a glance:</p>{notice}{hidden}"), true),
        // a short lead before a button is no article before it
        (format!("<p>At a glance:</p><button>Show</button>{hidden}"), false),
        // other content after it is not the end of the article
        (format!("{prose}{notice}{hidden}<div>Related stories</div>"), false),
    ];
    for (body, revealed) in cases {
        let mut dom = Dom::new();
        let root = tree(&mut dom, &format!("<html><body><article>{body}</article></body></html>"));
        reveal_hidden_continuation(&mut dom, root);
        let rest = XPath::compiled(".//div[@class='rest']").select(&dom, root)[0];
        assert_eq!(dom.get(rest, "style").is_none(), revealed, "{body}");
        if revealed && body.contains("Hold tight") {
            assert!(!dom.text_content(root).contains("Hold tight"));
        }
    }
}
