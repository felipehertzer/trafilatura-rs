//! The fork's tests/jt_unit_tests.py: the jusText-derived fallback.
//!
//! Python-only cases, and what stands for them here: `try_justext(None, None)` (no tree) has no
//! Rust form, a tree is always given; the TypeError for the former `target_language` argument is
//! a compile error in Rust. `etree.fromstring` on XHTML gives namespaced tags, built as such.

use trafilatura::external::{justext_rescue, try_justext};
use trafilatura::justext::extract_paragraphs;
use trafilatura::parse::fromstring;
use trafilatura::settings::Options;
use trafilatura::tree::{Dom, Node};
use trafilatura::utils::trim;

const LONG: &str = "This sentence is long enough to be classified as content by itself. This sentence is long enough to be classified as content by itself. This sentence is long enough to be classified as content by itself. ";

fn long_strip() -> &'static str {
    LONG.trim()
}

fn page(dom: &mut Dom, html: &str) -> Node {
    fromstring(dom, html).unwrap()
}

fn texts(dom: &mut Dom, tree: Node) -> Vec<String> {
    extract_paragraphs(dom, tree).into_iter().map(|(text, ..)| text).collect()
}

fn texts_of(html: &str) -> Vec<String> {
    let mut dom = Dom::new();
    let tree = page(&mut dom, html);
    texts(&mut dom, tree)
}

fn plain() -> Options {
    Options::default()
}

#[test]
fn test_justext_hardening() {
    let my_html = r#"<html><head><meta http-equiv="content-language" content="EN"/></head><body><div="article-body"><p>Text.<!-- comment --><?php echo "This is a PHP processing instruction"; ?></p></div></body></html>"#;
    let mut dom = Dom::new();
    let tree = page(&mut dom, my_html);
    let body = try_justext(&mut dom, tree, &plain());
    assert_eq!(dom.to_xml(body), "<body/>");
}

#[test]
fn test_justext_lite() {
    let long = LONG;
    let my_html = format!(
        "<html><body><div><p>{long}</p><p>Short line.</p><p>{long}<!-- note -->More.</p>\
         <ul><li><a href=\"#\">Home</a></li><li><a href=\"#\">About</a></li></ul>\
         <p>© 2026 Company</p><select><option>{long}</option></select><div><br></div></div></body></html>"
    );
    assert_eq!(texts_of(&my_html), [long_strip().to_owned(), "Short line.".to_owned(), format!("{long}More.")]);
    let my_html = format!("<html><body><div><select><option>{long}</option></select>{long}</div></body></html>");
    assert_eq!(texts_of(&my_html), [long_strip()]);
    let my_html =
        format!("<html><body><p>{long}</p><div><a href=\"#\">{long}</a></div><p>Short line.</p></body></html>");
    assert_eq!(texts_of(&my_html), [long_strip()]);
    let mid = "A medium paragraph, longer than fifty characters but short.";
    let my_html = format!(
        "<html><body><div><a href=\"#\">Home</a> <a href=\"#\">About us</a></div><p>{mid}</p><p>Short line.</p><p>{long}</p></body></html>"
    );
    assert_eq!(texts_of(&my_html), [mid, "Short line.", long_strip()]);
    let my_html = format!(
        "<html><body><p>{long}</p><p>Short line.</p><p>{mid}</p><div><a href=\"#\">Home</a> <a href=\"#\">About us</a></div></body></html>"
    );
    assert_eq!(texts_of(&my_html), [long_strip(), "Short line.", mid]);
    let my_html = format!("<html><body><p>{long}<b>one</b> <i>two</i></p></body></html>");
    assert_eq!(texts_of(&my_html), [format!("{long}one two")]);

    // line breaks are kept, other whitespace is collapsed
    let mut dom = Dom::new();
    let root = dom.element("body");
    let paragraph = dom.sub_element(root, "p");
    dom.set_text(paragraph, Some(format!("{long}\r  {long}")));
    assert_eq!(texts(&mut dom, root), [format!("{}\n{}", long_strip(), long_strip())]);

    let my_html = format!("<html><body><p>{long}</p><p><a href=\"#\">x <b>{long}</b></a> tail</p></body></html>");
    assert_eq!(texts_of(&my_html), [long_strip()]);
    let my_html = format!(
        "<html><body><p>{long}</p><textarea hidden>{long}</textarea>{long}<marquee>{long}</marquee></body></html>"
    );
    assert_eq!(texts_of(&my_html), [long_strip(), long_strip()]);
    let my_html = format!("<html><body><p>{long}foo<textarea>x</textarea>bar<marquee>x</marquee>baz</p></body></html>");
    assert_eq!(texts_of(&my_html), [format!("{long}foo bar baz")]);
    let markup = format!("&lt;div class='ad'&gt;{long}&lt;/div&gt;");
    let my_html =
        format!("<html><body><p>{long}<iframe>{markup}</iframe>after</p><noscript>{markup}</noscript></body></html>");
    assert_eq!(texts_of(&my_html), [format!("{long}after")]);
    let my_html = format!("<html><body><noscript><p>{long}</p></noscript><noscript>{long}</noscript></body></html>");
    assert_eq!(texts_of(&my_html), [long_strip(), long_strip()]);
    let my_html = format!(
        "<html><body><div>{long}<div style=\"display: none\">{long}</div>after</div><div class=\"faq-answer\" style=\"display:none\">{long}</div></body></html>"
    );
    assert_eq!(texts_of(&my_html), [format!("{long}after"), long_strip().to_owned()]);
    let my_html = format!("<html style=\"display:none\"><body style=\"display: none\"><p>{long}</p></body></html>");
    assert_eq!(texts_of(&my_html), [long_strip()]);
    let mut dom = Dom::new();
    let root = dom.element("div");
    dom.set(root, "style", "display:none");
    let paragraph = dom.sub_element(root, "p");
    dom.set_text(paragraph, Some(long.to_owned()));
    assert_eq!(texts(&mut dom, root), [long_strip()]);

    // no stopwords: scripts without a jusText stoplist are classified like the others
    let thai = "ภาษาไทยเป็นภาษาราชการของประเทศไทยและมีผู้พูดหลายสิบล้านคนทั่วประเทศ ".repeat(3);
    let amharic = "አማርኛ የኢትዮጵያ የሥራ ቋንቋ ሲሆን በብዙ ሚሊዮን ሰዎች ይነገራል። ".repeat(4);
    let my_html = format!("<html><body><div><a href=\"#\">หน้าแรก</a></div><p>{thai}</p><p>{amharic}</p></body></html>");
    assert_eq!(texts_of(&my_html), [thai.trim(), amharic.trim()]);

    // namespaced tags (an XHTML document read as XML), deep trees
    let mut dom = Dom::new();
    let namespaced = |tag: &str| format!("{{http://www.w3.org/1999/xhtml}}{tag}");
    let html = dom.element(&namespaced("html"));
    let body = dom.sub_element(html, &namespaced("body"));
    for _ in 0..2 {
        let paragraph = dom.sub_element(body, &namespaced("p"));
        dom.set_text(paragraph, Some(long.to_owned()));
    }
    assert_eq!(texts(&mut dom, html).len(), 2);
    let mut dom = Dom::new();
    let root = dom.element("body");
    let mut elem = root;
    for _ in 0..5000 {
        elem = dom.sub_element(elem, "div");
    }
    let paragraph = dom.sub_element(elem, "p");
    dom.set_text(paragraph, Some(long.to_owned()));
    assert_eq!(texts(&mut dom, root), [long_strip()]);

    // basic_cleaning targets are skipped with their tail kept, the input tree is left untouched
    let my_html = format!(
        "<html><body><div>{long}<aside>{long}</aside>tail</div><div id=\"cookie-banner\"><p>{long}</p></div><p>{long}</p></body></html>"
    );
    let mut dom = Dom::new();
    let tree = page(&mut dom, &my_html);
    let before = dom.to_xml(tree);
    assert_eq!(texts(&mut dom, tree), [format!("{long}tail"), long_strip().to_owned()]);
    assert_eq!(dom.to_xml(tree), before);

    // block kinds from the enclosing tags, lists grouped in the output
    let my_html = format!(
        "<html><body><h2><span>{long}</span></h2><ul><li>{long}</li><li><p>{long}</p></li></ul>\
         <pre>{long}</pre><blockquote><p>{long}</p></blockquote><div>{long}</div></body></html>"
    );
    let mut dom = Dom::new();
    let tree = page(&mut dom, &my_html);
    let kinds: Vec<String> = extract_paragraphs(&mut dom, tree).into_iter().map(|(_, kind, ..)| kind).collect();
    assert_eq!(kinds, ["h2", "ul", "ul", "code", "quote", "p"]);
    let tree = page(&mut dom, &my_html);
    let result = try_justext(&mut dom, tree, &plain());
    let tags: Vec<&str> = dom.iter(result).into_iter().map(|elem| dom.tag(elem)).collect();
    assert_eq!(tags, ["body", "head", "list", "item", "item", "code", "quote", "p"]);
    assert_eq!(dom.get(dom.children(result)[0], "rend"), Some("h2"));

    let rends = |html: &str| -> Vec<(Option<String>, usize)> {
        let mut dom = Dom::new();
        let tree = page(&mut dom, html);
        let result = try_justext(&mut dom, tree, &plain());
        dom.children(result).iter().map(|elem| (dom.get(*elem, "rend").map(str::to_owned), dom.len(*elem))).collect()
    };
    let tags_lens = |html: &str| -> Vec<(String, usize)> {
        let mut dom = Dom::new();
        let tree = page(&mut dom, html);
        let result = try_justext(&mut dom, tree, &plain());
        dom.children(result).iter().map(|elem| (dom.tag(*elem).to_owned(), dom.len(*elem))).collect()
    };
    let my_html = format!("<html><body><ol><li>{long}</li><li>{long}</li></ol><ul><li>{long}</li></ul></body></html>");
    assert_eq!(rends(&my_html), [(Some("ol".to_owned()), 2), (Some("ul".to_owned()), 1)]);
    let my_html =
        format!("<html><body><ul><li>{long}</li></ul><ul><li>{long}</li><li><pre>{long}</pre></li></ul></body></html>");
    assert_eq!(tags_lens(&my_html), [("list".to_owned(), 1), ("list".to_owned(), 1), ("code".to_owned(), 0)]);
    let my_html = format!("<html><body><ul><li>{long}<ol><li>{long}</li></ol></li><li>{long}</li></ul></body></html>");
    assert_eq!(rends(&my_html), [(Some("ul".to_owned()), 3)]);
    let my_html = format!("<html><body><dl><dt>{long}</dt><dd>{long}</dd></dl><dl><dt>{long}</dt></dl></body></html>");
    assert_eq!(tags_lens(&my_html), [("list".to_owned(), 2), ("list".to_owned(), 1)]);

    // characters lxml rejects are removed from the text, the rest of the output stays
    let mut dom = Dom::new();
    let tree = page(&mut dom, &format!("<html><body><p>{long}</p><p>{long}x\x01y\u{200c}z</p></body></html>"));
    let result = try_justext(&mut dom, tree, &plain());
    let ends: Vec<String> = dom
        .children(result)
        .iter()
        .map(|elem| {
            let text: Vec<char> = dom.text_or_empty(*elem).chars().collect();
            text[text.len() - 4..].iter().collect()
        })
        .collect();
    assert_eq!(ends, ["elf.", "xy\u{200c}z"]);

    // only the direct parent makes a heading: an unclosed one can hold the rest of the page
    let mut dom = Dom::new();
    let tree = page(&mut dom, &format!("<html><body><h1>{long}<div>{long}</div></h1></body></html>"));
    let kinds: Vec<String> = extract_paragraphs(&mut dom, tree).into_iter().map(|(_, kind, ..)| kind).collect();
    assert_eq!(kinds, ["h1", "p"]);

    // code keeps its indentation and line breaks, also between inline elements
    let code = format!("def f(x):\n    if x:\n        return x  # {long}");
    let my_html = format!("<html><body><pre>\n{code}<br><span>a</span>\n    <span>b</span>\n</pre></body></html>");
    assert_eq!(texts_of(&my_html), [format!("{code}\na\n    b")]);

    let my_html = format!("<html><body><p>{long}</p><div style=\"DISPLAY : NONE\">{long}</div></body></html>");
    assert_eq!(texts_of(&my_html), [long_strip()]);
    let my_html = format!(
        "<html><head><title>{long}</title></head><body><section>{long}</section><section>{long}</section></body></html>"
    );
    assert_eq!(texts_of(&my_html), [long_strip(), long_strip()]);
}

fn markup_options() -> Options {
    Options {
        links: true,
        formatting: true,
        images: true,
        url: Some("https://example.org/a/".to_owned()),
        ..Options::default()
    }
}

#[test]
fn test_justext_lite_markup() {
    let long = LONG;
    let my_html = format!(
        "<html><body><p>{long}<b>bold</b>, <a href=\"/x\">a <i>link</i></a><span> and</span> <img src=\"a.jpg\"> end.</p>\
         <em><div>{long}</div><div>{long}</div></em><p>{long}x <code>y </code>\n z</p></body></html>"
    );
    let mut dom = Dom::new();
    let tree = page(&mut dom, &my_html);
    let plain_body = try_justext(&mut dom, tree, &plain());
    let lens: Vec<usize> = dom.children(plain_body).iter().map(|elem| dom.len(*elem)).collect();
    assert_eq!(lens, [0, 0, 0, 1]);
    let first = dom.children(plain_body)[0];
    assert_eq!(dom.text_or_empty(first), format!("{long}bold, a link and end."));
    let fourth = dom.children(plain_body)[3];
    assert_eq!(dom.to_xml(fourth), format!("<p>{long}x <code>y</code>\nz</p>"));
    let plain_text =
        trim(&dom.children(plain_body).iter().map(|elem| dom.itertext(*elem).concat()).collect::<Vec<_>>().join(" "));

    let tree = page(&mut dom, &my_html);
    let (body, text) = justext_rescue(&mut dom, tree, &markup_options());
    let blocks = dom.children(body).to_vec();
    assert_eq!(
        dom.to_xml(blocks[0]),
        format!(
            "<p>{long}<hi rend=\"#b\">bold</hi>, <ref target=\"https://example.org/x\">a <hi rend=\"#i\">link</hi></ref> and \
             <graphic src=\"https://example.org/a/a.jpg\"/>end.</p>"
        )
    );
    for block in &blocks[1..3] {
        assert_eq!(dom.to_xml(*block), format!("<p><hi rend=\"#i\">{}</hi></p>", long_strip()));
    }
    assert_eq!(text, plain_text);

    let my_html = format!(
        "<html><body><h2>{long}<b>h</b></h2><ul><li>{long}<b>i</b></li></ul>\
         <p>{long}<a href=\"/z\x01\"><img src=\"b.jpg\" alt=\"p\x0bq\">pic</a></p></body></html>"
    );
    let tree = page(&mut dom, &my_html);
    let (body, _) = justext_rescue(&mut dom, tree, &markup_options());
    let written: Vec<String> = dom.children(body).iter().map(|elem| dom.to_xml(*elem)).collect();
    assert_eq!(
        written,
        [
            format!("<head rend=\"h2\">{long}<hi rend=\"#b\">h</hi></head>"),
            format!("<list rend=\"ul\"><item>{long}<hi rend=\"#b\">i</hi></item></list>"),
            format!(
                "<p>{long}<graphic src=\"https://example.org/a/b.jpg\" alt=\"pq\"/><ref target=\"https://example.org/z\">pic</ref></p>"
            ),
        ]
    );
    let tree = page(&mut dom, &format!("<html><body><p>{long}<img data-src-large=\"c.jpg\"></p></body></html>"));
    let (body, _) = justext_rescue(&mut dom, tree, &markup_options());
    assert_eq!(
        dom.to_xml(dom.children(body)[0]),
        format!("<p>{}<graphic src=\"https://example.org/a/c.jpg\"/></p>", long_strip())
    );
}

#[test]
fn test_justext_lite_leaves_dialogs_out() {
    for opening in
        ["<dialog open>", "<div class=\"modal\" role=\"dialog\">", "<div class=\"consent\" role=\"AlertDialog\">"]
    {
        let closing = if opening.starts_with("<dialog") { "</dialog>" } else { "</div>" };
        let choices: String = ["Weekly", "Daily", "Politics"]
            .iter()
            .map(|name| {
                format!(
                    "<label><input type='checkbox'><span>{name}: the week's finest content carefully selected to bring you \
                     the best articles directly in your inbox, once per week, every week of the year.</span></label>"
                )
            })
            .collect();
        let story: String = (0..4)
            .map(|number| {
                format!(
                    "<p>Paragraph {number}: the council confirmed on Saturday that bridge number {number} will open to \
                     traffic next month, after the repairs that closed it for most of the year were finished early.</p>"
                )
            })
            .collect();
        let my_html = format!("<html><body>{opening}{choices}{closing}<div>{story}</div></body></html>");
        let joined = texts_of(&my_html).join(" ");
        assert!(!joined.contains("finest content"), "{opening}");
        assert!(joined.contains("bridge number 3"));
        let mut dom = Dom::new();
        let tree = page(&mut dom, &my_html);
        let result = try_justext(&mut dom, tree, &plain());
        assert!(!trim(&dom.itertext(result).join(" ")).contains("finest content"));
    }
}
