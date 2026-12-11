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
