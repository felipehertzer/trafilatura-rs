use super::*;

fn tree(dom: &mut Dom, html: &str) -> Node {
    crate::xmlread::fromstring(dom, html, false).unwrap()
}

#[test]
fn the_tei_dtd_reads() {
    assert!(TEI_DTD.elements.len() > 250, "{}", TEI_DTD.elements.len());
    assert!(TEI_DTD.attributes.contains_key("TEI"));
}

#[test]
fn content_models_and_attributes_are_checked() {
    let dtd = Dtd::parse(
        r#"<!ENTITY % inline "hi | ref">
<!ELEMENT doc (head?, (p | list)+)>
<!ELEMENT head (#PCDATA)>
<!ELEMENT p (#PCDATA | %inline;)*>
<!ELEMENT list (item+)>
<!ELEMENT item (#PCDATA)>
<!ELEMENT hi (#PCDATA)>
<!ELEMENT ref (#PCDATA)>
<!ELEMENT lb EMPTY>
<!ATTLIST doc version CDATA #FIXED "1" lang NMTOKEN #IMPLIED>
<!ATTLIST p id ID #IMPLIED kind (a | b) "a">
<!ATTLIST ref target IDREF #REQUIRED>"#,
    )
    .unwrap();
    let mut dom = Dom::new();
    let valid =
        tree(&mut dom, "<doc version='1'><head>x</head><p id='p1'>a <hi>b</hi></p>\n<list><item>c</item></list></doc>");
    assert_eq!(dtd.errors(&dom, valid), Vec::<String>::new());
    for invalid in [
        "<doc><list/></doc>",
        "<doc>text<p/></doc>",
        "<doc><p><lb/></p></doc>",
        "<doc version='2'><p/></doc>",
        "<doc><p kind='c'/></doc>",
        "<doc><p><ref>x</ref></p></doc>",
        "<doc><p><ref target='nowhere'>x</ref></p></doc>",
        "<doc><p id='a'/><p id='a'/></doc>",
        "<doc><foo/></doc>",
        "<doc lang='a b'><p/></doc>",
        "<html><body/></html>",
    ] {
        let root = tree(&mut dom, invalid);
        assert!(!dtd.validate(&dom, root), "{invalid}");
    }
}
