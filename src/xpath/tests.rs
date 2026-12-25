use super::*;
use crate::parse::load_html;

fn page(dom: &mut Dom, body: &str) -> Node {
    load_html(dom, &format!("<html><body>{body}</body></html>")).unwrap()
}

fn tags(dom: &Dom, nodes: &[Node]) -> Vec<String> {
    nodes.iter().map(|node| format!("{}#{}", dom.tag(*node), dom.get_or_empty(*node, "id"))).collect()
}

#[test]
fn a_positional_predicate_counts_per_parent() {
    let mut dom = Dom::new();
    let root = page(&mut dom, "<div id=a><p id=1></p><p id=2></p></div><div id=b><p id=3></p></div>");
    let per_parent = XPath::compiled(".//p[1]").select(&dom, root);
    assert_eq!(tags(&dom, &per_parent), ["p#1", "p#3"]);
    let first = XPath::compiled("(.//p)[1]").select(&dom, root);
    assert_eq!(tags(&dom, &first), ["p#1"]);
    let last = XPath::compiled("(.//p)[last()]").select(&dom, root);
    assert_eq!(tags(&dom, &last), ["p#3"]);
    assert_eq!(tags(&dom, &XPath::compiled("//div[2]/p").select(&dom, root)), ["p#3"]);
}

#[test]
fn re_test_on_two_attributes_tests_the_first_in_the_markup() {
    let mut dom = Dom::new();
    let root = page(&mut dom, "<div id=x1 class=comments></div><div class=comments id=x2></div>");
    let found = XPath::compiled(".//div[re:test(@id|@class, '^comm')]").select(&dom, root);
    assert_eq!(tags(&dom, &found), ["div#x2"]);
    let insensitive = XPath::compiled(".//div[re:test(@class, 'COMMENTS', 'i')]").select(&dom, root);
    assert_eq!(insensitive.len(), 2);
    // A lookahead goes to the backtracking engine.
    let lookahead = XPath::compiled(".//div[re:test(@class, '^comment(?!ary)')]").select(&dom, root);
    assert_eq!(lookahead.len(), 2);
}

#[test]
fn functions_comparisons_and_axes() {
    let mut dom = Dom::new();
    let root = page(
        &mut dom,
        "<main><h2 id=h>Head</h2><div id=d class='Main-Content x' style='display: none'>  a   long \n text  </div>\
         <section id=s><h2 id=h2>Second</h2></section><a href='/x' rel='author'>me</a></main>",
    );
    let xp = |source: &str| XPath::compiled(source);
    assert_eq!(
        tags(&dom, &xp("//*[contains(translate(@class, 'CM','cm'), 'main-content')]").select(&dom, root)),
        ["div#d"]
    );
    assert_eq!(tags(&dom, &xp("//div[normalize-space() = 'a long text']").select(&dom, root)), ["div#d"]);
    assert_eq!(tags(&dom, &xp("//div[string-length(normalize-space()) >= 11]").select(&dom, root)), ["div#d"]);
    assert_eq!(
        tags(&dom, &xp("//div[string-length(normalize-space()) > 11]").select(&dom, root)),
        Vec::<String>::new()
    );
    assert_eq!(tags(&dom, &xp("//h2[not(preceding::h2)]").select(&dom, root)), ["h2#h"]);
    assert_eq!(tags(&dom, &xp("//*[starts-with(local-name(), 'sec')]").select(&dom, root)), ["section#s"]);
    assert_eq!(tags(&dom, &xp("//h2[ancestor::section]").select(&dom, root)), ["h2#h2"]);
    assert_eq!(
        tags(&dom, &xp("//*[self::div or self::section][contains(@style, 'display: none')]").select(&dom, root)),
        ["div#d"]
    );
    assert_eq!(tags(&dom, &xp(".//section/descendant::h2 | .//h2[@id='h']").select(&dom, root)), ["h2#h", "h2#h2"]);
    assert_eq!(xp("//a[@rel='author']/@href").strings(&dom, root), ["/x"]);
    assert_eq!(xp("//h2/text()").strings(&dom, root), ["Head", "Second"]);
    assert_eq!(
        tags(&dom, &xp("//*[@data-missing or not(@id)]").select(&dom, root)),
        // No head content: no head, as libxml2 builds the page.
        ["html#", "body#", "main#", "a#"]
    );
    assert_eq!(tags(&dom, &xp("//h2[not(//h1)]").select(&dom, root)).len(), 2);
    assert_eq!(tags(&dom, &xp("//section[.//h2]").select(&dom, root)), ["section#s"]);
    assert_eq!(tags(&dom, &xp("//div/following-sibling::*[1]").select(&dom, root)), ["section#s"]);
    assert_eq!(tags(&dom, &xp("//section/preceding-sibling::*[1]").select(&dom, root)), ["div#d"]);
    assert!(XPath::new("//div[").is_err());
    assert!(XPath::new("//div[unknown()]").is_err());
}

#[test]
fn a_call_with_the_wrong_number_of_arguments_does_not_compile() {
    for source in [
        "//section[not()]",
        "//section[not(@id, @class)]",
        "//aside[count() > 1]",
        "//aside[contains(@class)]",
        "//aside[contains(@class, 'a', 'b')]",
        "//p[substring('x')]",
        "//p[translate(@id, 'a')]",
        "//p[concat('x')]",
        "//p[last(1)]",
        "//p[re:test(@id)]",
        "//p[string(@id, @class)]",
    ] {
        let error = XPath::new(source).err().unwrap_or_else(|| panic!("{source} compiles"));
        assert!(error.contains("wrong number of arguments"), "{source}: {error}");
    }
    for source in [
        "//p[string()]",
        "//p[normalize-space()]",
        "//p[string-length() > 3]",
        "//*[name() = 'p']",
        "//p[number() = 1]",
    ] {
        XPath::new(source).unwrap();
    }
}

#[test]
fn sources_prune_expressions_compile() {
    for source in [
        "//header | //footer | //nav",
        "//div[contains(@class, 'noPrint')] | //div[contains(@id, 'Tooltip')] | //button | //ul  | //time",
        "//div[@data-test='article-cta'] | //div[@data-test='article-contact-us']",
        "//div[contains(concat(' ', normalize-space(@class), ' '), ' custom-widget-membership ')]",
        "//div[@class='footer'] | //div[@class='header']",
    ] {
        XPath::new(source).unwrap();
    }
    let mut dom = Dom::new();
    let root = page(
        &mut dom,
        "<div class='a  custom-widget-membership b'></div><div class='custom-widget-membership-x'></div>",
    );
    let found =
        XPath::compiled("//div[contains(concat(' ', normalize-space(@class), ' '), ' custom-widget-membership ')]")
            .select(&dom, root);
    assert_eq!(found.len(), 1);
}

#[test]
fn text_nodes_lie_on_the_following_preceding_and_sibling_axes() {
    let mut dom = Dom::new();
    let root = page(
        &mut dom,
        "<div id=a>before<span id=s>one</span>after</div><h1 id=h>Title<b id=b>bold</b></h1><p id=p>next</p>",
    );
    let first = |expr: &str| tags(&dom, &XPath::compiled(expr).select(&dom, root));
    // nearest first backward: the tail of the span, not the text inside the headline
    assert_eq!(first("//h1/preceding::text()[1]/parent::*"), ["div#a"]);
    assert_eq!(first("//h1/preceding::text()[2]/parent::*"), ["span#s"]);
    // forward: the headline's own texts are inside it, not after it
    assert_eq!(first("//h1/following::text()[1]/parent::*"), ["p#p"]);
    // from a text node: the span follows the div's own text, the div's tail text precedes nothing in it
    assert_eq!(first("//div/text()[1]/following-sibling::*"), ["span#s"]);
    assert_eq!(first("//div/text()[2]/preceding-sibling::node()[1]"), ["span#s"]);
    assert_eq!(first("//span/following-sibling::text()/parent::*"), ["div#a"]);
    assert_eq!(first("//b/preceding-sibling::text()/parent::*"), ["h1#h"]);
    assert_eq!(first("//div/text()[1]/following::*[1]"), ["span#s"]);
    assert_eq!(first("//p/text()/preceding::*[1]"), ["b#b"]);
}
