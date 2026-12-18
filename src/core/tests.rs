use super::*;

fn page(body: &str) -> String {
    format!("<!doctype html><html><head><title>A story - Site</title></head><body>{body}</body></html>")
}

const PARAGRAPH: &str = "This is a paragraph of the article that holds enough words to be taken as the main text of the page by the extractor, as a real story would.";
const SECOND: &str = "A second paragraph tells what happened next, with names, places and the numbers that the reader came to the story for in the first place.";
const THIRD: &str = "The third paragraph closes the story: what comes now, who decides it, and when the next part of it is expected to be known to everyone.";

#[test]
fn the_article_text_comes_out_without_the_page_chrome() {
    let html = page(&format!(
        "<nav><a href='/'>Home</a> <a href='/news'>News</a></nav><article><h1>A story</h1><p>{PARAGRAPH}</p><p>{SECOND}</p><p>{THIRD}</p></article><footer>Copyright 2026 Site</footer>"
    ));
    let options = Options {
        format: Format::Python,
        with_metadata: true,
        url: Some("https://site.example.com/a-story".to_owned()),
        ..Options::default()
    };
    let (_, document) = bare_extraction(&html, &options, &[]).unwrap();
    let text = document.text.unwrap();
    assert!(text.starts_with("A story\n"), "{text}");
    assert!(text.contains(PARAGRAPH) && text.contains(SECOND) && text.contains(THIRD), "{text}");
    assert!(!text.contains("Home") && !text.contains("Copyright"), "{text}");
    assert_eq!(document.title.as_deref(), Some("A story"));
}

#[test]
fn the_callers_prune_expression_removes_its_part() {
    let html = page(&format!(
        "<article><p>{PARAGRAPH}</p><div class='promo'><p>Subscribe to our great newsletter today, it is free and full of news.</p></div><p>{SECOND}</p></article>"
    ));
    let prune = [XPath::compiled("//div[@class='promo']")];
    let options = Options { format: Format::Python, ..Options::default() };
    let (_, document) = bare_extraction(&html, &options, &prune).unwrap();
    assert!(!document.text.unwrap().contains("Subscribe"));
}

#[test]
fn a_loaded_page_is_extracted_as_its_markup_is_and_with_the_callers_changes() {
    let html = page(&format!(
        "<article><h1>A story</h1><p>{PARAGRAPH}</p><p class='late' hidden>{SECOND}</p><p>{THIRD}</p></article>"
    ));
    let options = Options { format: Format::Python, with_metadata: true, ..Options::default() };
    let hidden = [XPath::compiled("//*[@hidden]")];
    let mut dom = Dom::new();
    let tree = crate::parse::load_html(&mut dom, &html).unwrap();
    let from_tree = bare_extraction_tree(dom, tree, &options, &hidden).unwrap().1;
    let from_markup = bare_extraction(&html, &options, &hidden).unwrap().1;
    assert_eq!(from_tree.text, from_markup.text);
    assert!(!from_tree.text.unwrap().contains(SECOND));
    // An attribute the caller takes out of the tree changes what the prune finds.
    let mut dom = Dom::new();
    let tree = crate::parse::load_html(&mut dom, &html).unwrap();
    let late = XPath::compiled("//p[@class='late']").select(&dom, tree)[0];
    dom.remove_attr(late, "hidden");
    let shown = bare_extraction_tree(dom, tree, &options, &hidden).unwrap().1;
    assert!(shown.text.unwrap().contains(SECOND));
}

#[test]
fn an_empty_page_gives_nothing() {
    assert!(bare_extraction(page(""), &Options::default(), &[]).is_none());
    assert!(bare_extraction("plain text", &Options::default(), &[]).is_none());
}

#[test]
fn the_current_article_of_an_infinite_scroll_stays() {
    let mut dom = Dom::new();
    let tree = crate::parse::load_html(
        &mut dom,
        "<html><head><link rel='canonical' href='https://site.example.com/one/'></head><body><div id='scroll'>\
         <article data-url='https://site.example.com/one'><p>One</p></article><article data-url='https://site.example.com/two'><p>Two</p></article></div></body></html>",
    )
    .unwrap();
    let container = XPath::compiled("//div[@id='scroll']").select(&dom, tree);
    prune_appended_articles(&mut dom, tree, None, &container);
    let markup = dom.to_markup(tree);
    assert!(
        markup.contains("<body><article data-url=\"https://site.example.com/one\"><p>One</p></article></body>"),
        "{markup}"
    );
}

#[test]
fn url_keys_compare_without_scheme_query_or_slash() {
    assert_eq!(url_key(Some(" https://www.Example.com/a/?x=1#y ")), "example.com/a");
    assert_eq!(url_key(None), "");
}

/// Twelve paragraphs of a story behind a paywall, none repeating another's words.
fn story() -> Vec<String> {
    [
        "The new bridge over the Ovens River opens to traffic next month, the council confirmed on Tuesday.",
        "Works will close two lanes of Murphy Street until then, with detours signposted from the roundabout.",
        "Mayor Dean Rees said the project came in under budget after a dry winter let crews pour early.",
        "The old timber crossing, built in 1934, will stay open to walkers and cyclists as a heritage path.",
        "Traders on Reid Street asked for parking help during the closure, and the council agreed to a trial.",
        "A community picnic is planned for the opening weekend, with food trucks and a local brass band.",
        "Engineers tested the deck last week by parking six loaded trucks across its middle span overnight.",
        "VicRoads will review the speed limit on the approach once traffic counts are in after six months.",
        "The state government paid two thirds of the cost from its regional roads fund announced in 2024.",
        "Residents of the east side said the crossing will cut their trip to the hospital by ten minutes.",
        "Council will vote in March on naming the bridge after a local nurse who served in two world wars.",
        "Submissions on the name close on February 20, and can be made online or at the library counter.",
    ]
    .map(str::to_owned)
    .to_vec()
}

const GATE: &str = "<p>Subscribe to finish this story and read every one after it, plus the full archive.</p><p>View all subscription options</p>";
const STORY_URL: &str = "https://news.example.com/story";

fn own_article(fields: serde_json::Value) -> serde_json::Value {
    let mut article = serde_json::json!({
        "@context": "https://schema.org",
        "@type": "NewsArticle",
        "articleBody": story().join("\n\n"),
    });
    article.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    article
}

fn gated_page(article: &serde_json::Value, shown: usize, before: &str) -> String {
    let teaser: String = story()[..shown].iter().map(|line| format!("<p>{line}</p>")).collect();
    // as pages write it: a closing tag inside the data escaped, so the script element holds it all
    let article = article.to_string().replace("</", "<\\/");
    format!(
        r#"<html><head><link rel="canonical" href="{STORY_URL}"/><script type="application/ld+json">{article}</script></head><body><article><h1>Council bridge opens next month</h1>{before}{teaser}{GATE}</article></body></html>"#
    )
}

fn extracted(html: &str) -> String {
    let options = Options { format: Format::Python, url: Some(STORY_URL.to_owned()), ..Options::default() };
    bare_extraction(html, &options, &[]).unwrap().1.text.unwrap()
}

#[test]
fn a_paywall_teaser_reads_the_pages_own_article_body() {
    let before = "<p>The bridge from the river bank, where the works start.</p>";
    for article in [
        own_article(serde_json::json!({"url": STORY_URL})),
        own_article(serde_json::json!({"mainEntityOfPage": {"@type": "WebPage", "@id": STORY_URL}})),
        own_article(
            serde_json::json!({"@id": format!("{STORY_URL}#article"), "headline": "An SEO headline of its own"}),
        ),
        own_article(serde_json::json!({"headline": "Council bridge opens next month"})),
    ] {
        let text = extracted(&gated_page(&article, 2, before));
        // what came before the story stays; the story is whole and the gate is gone
        let mut expected = vec![
            "Council bridge opens next month".to_owned(),
            "The bridge from the river bank, where the works start.".to_owned(),
        ];
        expected.extend(story());
        assert_eq!(text.lines().collect::<Vec<_>>(), expected);
    }
}

#[test]
fn a_page_that_shows_the_story_keeps_its_extraction() {
    // the data words the story its own way (a sentence fewer): the page shows it whole
    let article = own_article(serde_json::json!({"url": STORY_URL, "articleBody": story()[..11].join(" ")}));
    let text = extracted(&gated_page(&article, 12, ""));
    assert_eq!(text.lines().skip(1).take(12).map(str::to_owned).collect::<Vec<_>>(), story());
    assert!(text.contains("Subscribe to finish"));
}

#[test]
fn another_storys_data_is_not_the_pages_body() {
    // a page that embeds a wire story's schema: neither its URL nor its headline is the page's
    let wire = own_article(
        serde_json::json!({"url": "https://wire.example.com/other", "headline": "Socceroos name their World Cup squad"}),
    );
    let text = extracted(&gated_page(&wire, 2, ""));
    assert_eq!(text.lines().skip(1).take(2).map(str::to_owned).collect::<Vec<_>>(), story()[..2]);
    assert!(text.contains("Subscribe to finish"));
    // nor is a short body, or one of a type that is no story
    for article in [
        own_article(serde_json::json!({"url": STORY_URL, "articleBody": story()[..3].join("\n")})),
        own_article(serde_json::json!({"url": STORY_URL, "@type": "LiveBlogPosting"})),
    ] {
        assert!(extracted(&gated_page(&article, 2, "")).contains("Subscribe to finish"));
    }
}

#[test]
fn a_subscription_offer_served_for_the_story_gives_way_to_its_body() {
    let offer = "<div><h2>The No. 1 source of news</h2><p>Digital $8 a week, billed weekly. Cancel anytime.</p></div>";
    let article = own_article(serde_json::json!({"headline": "Council bridge opens next month"}));
    let html = format!(
        r#"<html><head><link rel="canonical" href="{STORY_URL}"/><script type="application/ld+json">{article}</script></head><body><h1>Council bridge opens next month</h1>{offer}</body></html>"#
    );
    assert_eq!(extracted(&html).lines().map(str::to_owned).collect::<Vec<_>>(), story());
}

#[test]
fn paragraphs_a_cms_glued_together_come_apart() {
    use crate::baseline::json_paragraphs;
    assert_eq!(
        json_paragraphs(
            "The firm began in 2021.The network covered 200 sqkm.\u{201c}It works,\u{201d} he said.Then U.S. sites followed."
        ),
        [
            "The firm began in 2021.",
            "The network covered 200 sqkm.\u{201c}It works,\u{201d} he said.",
            "Then U.S. sites followed."
        ]
    );
    assert_eq!(json_paragraphs("<p>One.</p><p>Two <b>bold</b>.</p><br>Three"), ["One.", "Two bold.", "Three"]);
    assert_eq!(json_paragraphs("Line one.\n\nLine two."), ["Line one.", "Line two."]);
}

#[test]
fn a_live_blogs_updates_and_data_worded_its_own_way_leave_the_extraction() {
    // each update of a live blog carries the page's URL: a post of the page, not its article
    let live = serde_json::json!({
        "@context": "https://schema.org",
        "@type": "LiveBlogPosting",
        "url": STORY_URL,
        "liveBlogUpdate": [{"@type": "BlogPosting", "url": STORY_URL, "articleBody": story().join("\n")}],
    });
    assert!(extracted(&gated_page(&live, 2, "")).contains("Subscribe to finish"));
    // the page shows the story whole; the data runs its sentences together and escapes its entities twice
    let glued = story().concat().replacen(' ', "&amp;nbsp;", 3);
    let article = own_article(serde_json::json!({"url": STORY_URL, "articleBody": glued}));
    assert!(extracted(&gated_page(&article, 12, "")).contains("Subscribe to finish"));
}

#[test]
fn a_body_written_as_a_json_string_with_entities_escaped_twice_is_read() {
    let mut lines = story();
    lines.insert(4, "Reid &amp;amp; Co, the builder, finished the deck a week early.".to_owned());
    let body = serde_json::Value::String(lines.iter().map(|line| format!("<p>{line}</p>\n")).collect()).to_string();
    let article = own_article(serde_json::json!({"url": STORY_URL, "articleBody": body}));
    let expected: Vec<String> = lines.iter().map(|line| line.replace("&amp;amp;", "&")).collect();
    assert_eq!(
        extracted(&gated_page(&article, 2, "")).lines().skip(1).map(str::to_owned).collect::<Vec<_>>(),
        expected
    );
}

#[test]
fn a_scripts_text_in_the_body_is_left_out_or_keeps_the_extraction() {
    // a script in the body's markup is left out
    let markup: String = story().iter().map(|line| format!("<p>{line}</p>")).collect::<String>()
        + "<script>window.embeds = window.embeds || [];</script>";
    let article = own_article(serde_json::json!({"url": STORY_URL, "articleBody": markup}));
    assert_eq!(extracted(&gated_page(&article, 2, "")).lines().skip(1).map(str::to_owned).collect::<Vec<_>>(), story());
    // a script's text the CMS left once it took the tags out: the body is not the story alone
    let mut lines = story();
    lines.extend(["(() => {", "window.embeds = window.embeds || [];", "})()"].map(str::to_owned));
    let article = own_article(serde_json::json!({"url": STORY_URL, "articleBody": lines.join("\n")}));
    assert!(extracted(&gated_page(&article, 2, "")).contains("Subscribe to finish"));
}

#[test]
fn a_headline_written_with_character_references_names_the_page() {
    // the node names neither URL; its headline escapes the apostrophe the page's title shows
    let article =
        own_article(serde_json::json!({"headline": "Council bridge opens next month: the town&#39;s new crossing"}));
    let html = gated_page(&article, 2, "").replace(
        "<h1>Council bridge opens next month</h1>",
        "<h1>Council bridge opens next month: the town's new crossing</h1>",
    );
    let options = Options {
        format: Format::Python,
        url: Some("https://news.example.com/other-url".to_owned()),
        ..Options::default()
    };
    let text = bare_extraction(&html, &options, &[]).unwrap().1.text.unwrap();
    assert_eq!(text.lines().skip(1).map(str::to_owned).collect::<Vec<_>>(), story());
}
