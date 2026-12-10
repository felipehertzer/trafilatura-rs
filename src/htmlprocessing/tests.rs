use super::*;
use crate::parse::load_html;

pub(crate) const P1: &str =
    "The first paragraph of the story holds enough words to look like prose to every extractor that reads it here.";
pub(crate) const P2: &str =
    "The second paragraph goes on with the story, naming the people, the places and the numbers of what happened.";
pub(crate) const P3: &str =
    "A third paragraph ends it, with what comes next and when the next part is expected to be told to readers.";

pub(crate) fn story_page() -> String {
    format!(
        "<html><head><title>T</title></head><body><header><nav><ul><li><a href=\"/\">Home</a></li><li><a href=\"/n\">News</a></li></ul></nav></header>\
         <div class=\"content\"><article><h1>Story</h1><p>{P1}<br>line two</p><p>{P2}</p><blockquote>A quote</blockquote><ul><li>one</li><li>two</li></ul>\
         <p>{P3}</p><script>x()</script></article></div><footer><p>Copyright 2026</p></footer></body></html>"
    )
}

pub(crate) fn converted_story(dom: &mut Dom) -> Node {
    let tree = load_html(dom, &story_page()).unwrap();
    let options = Options::default();
    let cleaned = tree_cleaning(dom, tree, &options);
    convert_tags(dom, cleaned, &options, None)
}

#[test]
fn cleaning_and_conversion_give_the_output_markup() {
    let mut dom = Dom::new();
    let converted = converted_story(&mut dom);
    assert_eq!(
        dom.to_markup(converted),
        format!(
            "<html><body><header></header><div class=\"content\"><article><head rend=\"h1\">Story</head><p>{P1}<lb></lb>line two</p><p>{P2}</p>\
             <quote>A quote</quote><list rend=\"ul\"><item>one</item><item>two</item></list><p>{P3}</p></article></div></body></html>"
        )
    );
}

#[test]
fn a_list_of_links_is_boilerplate() {
    let mut dom = Dom::new();
    let list = dom.element("list");
    for (target, label) in [("/", "Home"), ("/n", "News")] {
        let item = dom.sub_element(list, "item");
        let link = dom.sub_element(item, "ref");
        dom.set(link, "target", target);
        dom.set_text(link, Some(label.to_owned()));
    }
    assert_eq!(link_density_test(&dom, list, false), (true, true));
    let paragraph = dom.element("p");
    dom.set_text(paragraph, Some("Some text that is long enough to be a paragraph of its own with ".to_owned()));
    let link = dom.sub_element(paragraph, "ref");
    dom.set(link, "target", "/x");
    dom.set_text(link, Some("a link".to_owned()));
    dom.set_tail(link, Some(" inside it, and more words after the link.".to_owned()));
    assert_eq!(link_density_test(&dom, paragraph, false), (false, false));
}
