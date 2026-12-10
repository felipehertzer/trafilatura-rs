use super::*;
use crate::htmlprocessing::tests::converted_story;

#[test]
fn the_body_expressions_find_the_article_first() {
    let mut dom = Dom::new();
    let converted = converted_story(&mut dom);
    let found: Vec<(usize, Vec<String>)> = BODY_XPATH
        .iter()
        .enumerate()
        .map(|(index, expression)| {
            (index, expression.select(&dom, converted).iter().map(|elem| dom.tag(*elem).to_owned()).collect::<Vec<_>>())
        })
        .filter(|(_, tags)| !tags.is_empty())
        .take(2)
        .collect();
    assert_eq!(found, vec![(1, vec!["article".to_owned()]), (3, vec!["div".to_owned()])]);
}
