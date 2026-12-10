use super::*;

#[test]
fn elements_texts_and_tails_are_read() {
    let mut dom = Dom::new();
    let root = fromstring(
        &mut dom,
        "<?xml version='1.0'?>\n<doc a='1 &amp; 2'>x &lt;y&#10;<b/>t<!-- c -->u<c>z</c></doc>\n",
        false,
    )
    .unwrap();
    assert_eq!(dom.to_xml(root), "<doc a=\"1 &amp; 2\">x &lt;y\n<b/>tu<c>z</c></doc>");
    assert!(fromstring(&mut dom, "<a><b></a>", false).is_err());
    assert!(fromstring(&mut dom, "<a/><b/>", false).is_err());
}

#[test]
fn blank_texts_go_as_the_parser_drops_them() {
    let mut dom = Dom::new();
    let root = fromstring(&mut dom, "<text>\n  <head>t1<p>t2</p></head>\n  <p>t3</p>\n</text>", true).unwrap();
    assert_eq!(dom.to_xml(root), "<text><head>t1<p>t2</p></head><p>t3</p></text>");
}
