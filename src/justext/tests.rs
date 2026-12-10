use crate::external::justext_rescue;
use crate::parse::load_html;
use crate::settings::Options;
use crate::tree::Dom;

#[test]
fn justext_keeps_the_prose_and_drops_the_links() {
    let paragraph = "The council met on Tuesday evening and the members of the council voted on the plan for the new school, which the town has been waiting for since the old one was closed in the spring of last year. ";
    let page = format!(
        "<html><body><ul><li><a href=\"/\">Home</a></li><li><a href=\"/a\">About us</a></li></ul><div><p>{}</p><p>{paragraph}</p><p>Share this</p></div></body></html>",
        paragraph.repeat(2)
    );
    let mut dom = Dom::new();
    let tree = load_html(&mut dom, &page).unwrap();
    let (_, text) = justext_rescue(&mut dom, tree, &Options::default());
    assert_eq!(text, paragraph.repeat(3).trim());
}
