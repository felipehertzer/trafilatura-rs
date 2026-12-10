use super::*;
use crate::htmlprocessing::tests::{P1, P2, P3, converted_story};

#[test]
fn the_main_extractor_takes_the_article() {
    let mut dom = Dom::new();
    let converted = converted_story(&mut dom);
    let (body, text) = extract_content(&mut dom, converted, &Options::default());
    assert_eq!(
        dom.to_markup(body),
        format!(
            "<body><head rend=\"h1\">Story</head><p>{P1}<lb></lb>line two</p><p>{P2}</p><quote>A quote</quote>\
             <list rend=\"ul\"><item>one</item><item>two</item></list><p>{P3}</p></body>"
        )
    );
    assert!(text.starts_with("Story ") && text.ends_with("told to readers."), "{text}");
}
