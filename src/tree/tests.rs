use super::*;
use crate::parse::load_html;

fn page(dom: &mut Dom, body: &str) -> Node {
    load_html(dom, &format!("<html><body>{body}</body></html>")).unwrap()
}

fn body(dom: &Dom, root: Node) -> Node {
    *dom.children(root).iter().find(|child| dom.is(**child, "body")).unwrap()
}

#[test]
fn text_and_tail_follow_the_markup() {
    let mut dom = Dom::new();
    let root = page(&mut dom, "<p>a<b>b</b>c<i>d</i></p>e");
    let body = body(&dom, root);
    let p = dom.children(body)[0];
    let (b, i) = (dom.children(p)[0], dom.children(p)[1]);
    assert_eq!(
        (dom.text(p), dom.text(b), dom.tail(b), dom.text(i), dom.tail(i)),
        (Some("a"), Some("b"), Some("c"), Some("d"), None)
    );
    assert_eq!(dom.tail(p), Some("e"));
    assert_eq!(dom.text_content(p), "abcd");
    assert_eq!(dom.itertext(body), ["a", "b", "c", "d", "e"]);
}

#[test]
fn removing_unwrapping_and_moving_keep_text_where_lxml_does() {
    let mut dom = Dom::new();
    let root = page(&mut dom, "<div>x<p>one</p>tail<span>two</span>end</div>");
    let div = dom.children(body(&dom, root))[0];
    let (p, span) = (dom.children(div)[0], dom.children(div)[1]);
    let copy = dom.deep_copy(div);
    dom.drop_tree(p);
    assert_eq!(dom.to_markup(div), "<div>xtail<span>two</span>end</div>");
    dom.drop_tag(span);
    assert_eq!(dom.to_markup(div), "<div>xtailtwoend</div>");
    // The copy is untouched, and removing takes the tail along.
    let first = dom.children(copy)[0];
    dom.remove(first);
    assert_eq!(dom.to_markup(copy), "<div>x<span>two</span>end</div>");
    let target = dom.element("section");
    let span = dom.children(copy)[0];
    dom.append(target, span);
    assert_eq!(dom.to_markup(target), "<section><span>two</span>end</section>");
    assert_eq!(dom.to_markup(copy), "<div>x</div>");
}

#[test]
fn strip_tags_and_elements_on_descendants() {
    let mut dom = Dom::new();
    let root = page(&mut dom, "<div><b>bold</b> and <i>it<b>x</b></i>!</div>");
    let div = dom.children(body(&dom, root))[0];
    let copy = dom.deep_copy(div);
    dom.strip_tags(div, |tag| tag == "b");
    assert_eq!(dom.to_markup(div), "<div>bold and <i>itx</i>!</div>");
    dom.strip_elements(copy, |tag| tag == "i", true);
    assert_eq!(dom.to_markup(copy), "<div><b>bold</b> and </div>");
    let siblings = dom.element("ul");
    let (a, b, c) = (dom.sub_element(siblings, "li"), dom.sub_element(siblings, "li"), dom.sub_element(siblings, "li"));
    assert_eq!((dom.next(a), dom.previous(c), dom.index(b)), (Some(b), Some(b), Some(1)));
    assert_eq!(dom.following_siblings(a), [b, c]);
    assert_eq!(dom.preceding_siblings(c), [b, a]);
    let d = dom.element("li");
    dom.add_next(a, d);
    let e = dom.element("li");
    dom.add_previous(a, e);
    assert_eq!(dom.len(siblings), 5);
    assert_eq!(dom.children(siblings)[2], d);
}

#[test]
fn an_element_is_written_back_as_html() {
    let mut dom = Dom::new();
    let tree = crate::parse::fromstring(
        &mut dom,
        r#"<div class="a&b" title='say "hi"'>x &lt; y<br>z<script>if (a < b) {}</script>t</div>"#,
    )
    .unwrap();
    assert_eq!(
        dom.to_html(tree),
        r#"<div class="a&amp;b" title="say &quot;hi&quot;">x &lt; y<br>z<script>if (a < b) {}</script>t</div>"#
    );
}
