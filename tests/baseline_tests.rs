//! The fork's tests/baseline_tests.py: the baseline extraction and html2txt.
//!
//! An element given by the caller (`html.fromstring(...)`) is a tree built with `parse::fromstring`
//! and passed to the `_tree` functions. The cases on private helpers (`_build_body`,
//! `_HTML_MARKUP`) are in the module's own tests.

use serde_json::json;
use trafilatura::baseline::{baseline_tree, html2txt_tree};
use trafilatura::parse::fromstring;
use trafilatura::tree::Dom;
use trafilatura::{baseline, html2txt};

fn jsonld_doc(payload: &str, body: &str) -> String {
    format!(r#"<html><head><script type="application/ld+json">{payload}</script></head><body>{body}</body></html>"#)
}

fn text_of(html: &str) -> String {
    baseline(html).2
}

/// `html.escape(text, quote=True)`.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

#[test]
fn test_baseline() {
    for empty in [&b""[..], ""[..].as_bytes()] {
        let (dom, body, text, length) = baseline(empty);
        assert_eq!(dom.tag(body), "body");
        assert_eq!(text, "");
        assert_eq!(length, 0);
    }
    assert_eq!(text_of("<invalid html>"), "");

    let article =
        format!("<html><body><article>{}</article></body></html>", "The article consists of this text.".repeat(10));
    for (doc, expected) in [
        (article.as_str(), "The article consists of this text."),
        (
            "<html><body><article><b>The article consists of this text.</b></article></body></html>",
            "The article consists of this text.",
        ),
        (
            "<html><body><quote>This is only a quote but it is better than nothing.</quote></body></html>",
            "This is only a quote but it is better than nothing.",
        ),
    ] {
        assert!(text_of(doc).contains(expected), "{doc}");
    }

    // Invalid JSON
    let invalid = r#"
        <html>
            <body>
                <script type="application/ld+json">
                    {"articleBody": "This is the article body, it has to be long enough to fool the length threshold which is set at len 100."  # invalid JSON
                </script>
            </body>
        </html>
    "#;
    assert_eq!(text_of(invalid), "");

    // JSON OK
    let valid = r#"
        <html>
            <body>
                <script type="application/ld+json">
                    {
                        "@type": "Article",
                        "articleBody": "This is the article body, it has to be long enough to fool the length threshold which is set at len 100."
                    }
                </script>
            </body>
        </html>
    "#;
    assert!(text_of(valid).chars().count() > 100);

    // articleBody wrapped in a single paragraph: markup is parsed, not returned literally
    let wrapped = r#"
        <html>
            <body>
                <script type="application/ld+json">
                    {
                        "@type": "Article",
                        "articleBody": "<p>This is the article body, it has to be long enough to fool the length threshold which is set at len 100.<\/p>"
                    }
                </script>
            </body>
        </html>
    "#;
    let result = text_of(wrapped);
    assert!(result.starts_with("This is the article body"));
    assert!(!result.contains("<p>"));

    // Real-world examples
    let my_document = r#"<html><body><script type="application/ld+json">{"description":"In letzter Zeit kam man am Begriff \"Hygge\", was so viel wie \"angenehm\" oder \"gemütlich\" bedeutet, ja nicht vorbei. Jetzt macht ihm ein neuer Glücks-Trend ...","image":[{"name":"Mit der Ikigai-Methode wirst du glücklicher","url":"https:\/\/image.brigitte.de\/10973004\/uncropped-0-0\/7d00b2658fd0a3b19e1b161f4657cc20\/Xw\/ikigai--1-.jpg","width":"2048","height":"1366","@type":"ImageObject"},{"name":"Mit der Ikigai-Methode wirst du glücklicher","url":"https:\/\/image.brigitte.de\/10973004\/16x9-1280-720\/bf947c7c24167d7c0adae0be10942d57\/Uf\/ikigai--1-.jpg","width":"1280","height":"720","@type":"ImageObject"},{"name":"Mit der Ikigai-Methode wirst du glücklicher","url":"https:\/\/image.brigitte.de\/10973004\/16x9-938-528\/bf947c7c24167d7c0adae0be10942d57\/JK\/ikigai--1-.jpg","width":"938","height":"528","@type":"ImageObject"},{"name":"Mit der Ikigai-Methode wirst du glücklicher","url":"https:\/\/image.brigitte.de\/10973004\/large1x1-622-622\/f5544b7d67e1be04f7729b130e7e0485\/KN\/ikigai--1-.jpg","width":"622","height":"622","@type":"ImageObject"}],"mainEntityOfPage":{"@id":"https:\/\/www.brigitte.de\/liebe\/persoenlichkeit\/ikigai-macht-dich-sofort-gluecklicher--10972896.html","@type":"WebPage"},"headline":"Ikigai macht dich sofort glücklicher!","datePublished":"2019-06-19T14:29:08+0000","dateModified":"2019-06-19T14:29:10+0000","author":{"name":"BRIGITTE.de","@type":"Organization"},"publisher":{"name":"BRIGITTE.de","logo":{"url":"https:\/\/image.brigitte.de\/11476842\/uncropped-0-0\/f19537e97b9189bf0f25ce924168bedb\/kK\/bri-logo-schema-org.png","width":"167","height":"60","@type":"ImageObject"},"@type":"Organization"},"articleBody":"In letzter Zeit kam man am Begriff \"Hygge\" (\"gemütlich\" oder \"angenehm\") nicht vorbei. Jetzt macht ihm ein neuer Glücks-Trend Konkurrenz: \"Ikigai\". Bist du glücklich? Schwierige Frage, nicht wahr? Viele von uns müssen da erst mal überlegen.","@type":"NewsArticle"}</script></body></html>"#;
    let result = text_of(my_document);
    assert!(result.starts_with("In letzter Zeit kam man"));
    assert!(result.ends_with("erst mal überlegen."));

    let my_document =
        "<html><body><div>   Document body...   </div><script> console.log('Hello world') </script></body></html>";
    assert_eq!(text_of(my_document), "Document body...");
}

#[test]
fn test_baseline_no_nested_element_duplication() {
    let filler = "Some surrounding paragraph text that is comfortably long enough to pass the one hundred character length gate.";
    let snippet = "pip install trafilatura";
    let doc = format!("<html><body><p>{filler}</p><p>Use <code>{snippet}</code> for setup.</p></body></html>");
    assert_eq!(text_of(&doc).matches(snippet).count(), 1);
    let doc = format!(
        "<html><body><blockquote><p>{filler}</p><p>Second paragraph inside the quote.</p></blockquote></body></html>"
    );
    assert_eq!(text_of(&doc).matches(filler).count(), 1);
}

#[test]
fn test_baseline_strategy_fallthrough() {
    let para = "Real paragraph content that should be extracted by the paragraph strategy, comfortably long enough for the gate.";
    let (_, _, result, length) = baseline(jsonld_doc(r#"{"articleBody": "Too short."}"#, &format!("<p>{para}</p>")));
    assert!(result.contains(para));
    assert!(length > 100);
}

#[test]
fn test_baseline_jsonld_shapes() {
    let body_text = "Body text from structured data, made comfortably long enough to pass the one hundred character length threshold.";
    let flat = format!(r#"{{"articleBody": "{body_text}"}}"#);
    let graph = format!(
        r#"{{"@context": "https://schema.org", "@graph": [{{"@type": "Article", "articleBody": "{body_text}"}}]}}"#
    );
    let wrapped = format!(r#"[{{"@type": "Article", "articleBody": "{body_text}"}}]"#);
    let mixed = format!(r#"[42, {{"@type": "Article", "articleBody": "{body_text}"}}]"#);
    for payload in [flat, graph, wrapped, mixed] {
        assert_eq!(text_of(&jsonld_doc(&payload, "")).matches(body_text).count(), 1, "{payload}");
    }
}

#[test]
fn test_baseline_jsonld_content() {
    let run = |body: &str| text_of(&jsonld_doc(&format!(r#"{{"articleBody": "{body}"}}"#), ""));
    let ctrl = "First line of the body text\n\twith a raw newline and a tab inside the JSON string, comfortably long enough to pass the gate.";
    assert!(run(ctrl).contains("First line of the body text with a raw newline"));
    let markup = "Opening text<br/>more after a break element<div>and inside a div</div> comfortably long enough to pass the one hundred character gate.";
    assert!(!run(markup).contains('<'));
    assert!(run(markup).contains("Opening text"));
    let escaped = "&lt;p&gt;Escaped paragraph body text that should come out clean, comfortably long enough to pass the one hundred character gate.&lt;/p&gt;";
    let result = run(escaped);
    assert!(!result.contains("&lt;"));
    assert!(result.contains("Escaped paragraph body text"));
    let prose =
        "Comparing a < b in plain prose should stay intact, with padding to exceed the one hundred character gate.";
    assert!(run(prose).contains("a < b"));
    let expr =
        "For x<y and z>0 the series converges absolutely, with plenty of extra padding to exceed the length gate here.";
    assert!(run(expr).contains("x<y and z>0"));
    let tagletters = "If p<q then u<s or i<b and c>d holds, with extra padding to comfortably exceed the one hundred character gate.";
    assert!(run(tagletters).contains("p<q"));
    assert!(run(tagletters).contains("i<b and c>d holds"));
}

#[test]
fn test_baseline_teaser_does_not_shadow_longer_body() {
    let desc = "Short marketing product blurb standing in as a JSON-LD teaser, just past the one hundred character content gate here.";
    let divs: String = (0..5)
        .map(|i| {
            format!(
                "<div>Real article paragraph number {i} with genuine sentence content that only the whole-body dump captures from these bare div elements on the page.</div>"
            )
        })
        .collect();
    let jsonld = format!(r#"{{"@type": "Product", "description": "{desc}"}}"#);
    assert!(text_of(&jsonld_doc(&jsonld, &divs)).contains("Real article paragraph number 3"));
}

#[test]
fn test_baseline_teaser_used_when_body_shorter() {
    let desc = "Full product description carrying the actual page content, comfortably longer than the sparse body below and past the gate.";
    let jsonld = format!(r#"{{"@type": "Product", "description": "{desc}"}}"#);
    assert!(text_of(&jsonld_doc(&jsonld, "<div>x</div>")).contains("Full product description"));
}

#[test]
fn test_baseline_description_teaser_tier() {
    for teaser_type in ["Product", "VideoObject"] {
        let teaser = "Description teaser standing in for page content, comfortably longer than the one hundred character gate here.";
        let fulltext = "The full body text which must take precedence over the description teaser and clears the gate comfortably.";
        let teaser_json = json!({"@type": teaser_type, "description": teaser}).to_string();
        assert!(text_of(&jsonld_doc(&teaser_json, "")).contains(teaser));
        let both =
            json!([{"@type": teaser_type, "description": teaser}, {"@type": "Article", "articleBody": fulltext}])
                .to_string();
        let outranked = text_of(&jsonld_doc(&both, ""));
        assert!(outranked.contains(fulltext) && !outranked.contains(teaser));
        let outranked = text_of(&jsonld_doc(&teaser_json, &format!("<p>{fulltext}</p>")));
        assert!(outranked.contains(fulltext) && !outranked.contains(teaser));
    }
}

#[test]
fn test_baseline_jsonld_double_embed() {
    let body = "Article body text embedded twice via duplicated JSON-LD scripts, comfortably longer than the one hundred character strategy gate.";
    let desc =
        "Video description standing in for page content here, comfortably longer than the one hundred character gate.";
    for (content, payload) in [
        (body, format!(r#"{{"articleBody": "{body}"}}"#)),
        (desc, format!(r#"{{"@type": "VideoObject", "description": "{desc}"}}"#)),
    ] {
        let script = format!(r#"<script type="application/ld+json">{payload}</script>"#);
        let text = text_of(&format!("<html><head>{script}{script}</head><body></body></html>"));
        assert_eq!(text.matches(content).count(), 1);
    }
}

const CTRL: &str =
    "before\x01after, with plenty of padding words to pass the one hundred character strategy gate comfortably.";

#[test]
fn test_baseline_control_chars_tree_input() {
    for doc in [
        jsonld_doc(&format!(r#"{{"articleBody": "{CTRL}"}}"#), ""),
        format!("<html><body><p>{CTRL}</p></body></html>"),
        format!("<html><body><div>{CTRL}</div></body></html>"),
    ] {
        let mut dom = Dom::new();
        let tree = fromstring(&mut dom, &doc).unwrap();
        let (_, text, length) = baseline_tree(&mut dom, tree);
        assert!(length > 100, "{doc}");
        assert!(!text.contains('\x01'));
        assert!(text.contains("before") && text.contains("after"));
    }
}

#[test]
fn test_baseline_nested_paragraph_not_duplicated() {
    let para = "Quoted paragraph text repeated by nesting here, made comfortably longer than the one hundred character strategy gate threshold.";
    let doc = format!("<html><body><blockquote>Attribution line: <p>{para}</p></blockquote></body></html>");
    assert_eq!(text_of(&doc).matches(para).count(), 1);
}

#[test]
fn test_baseline_paragraph_dedup_keeps_short_repeats() {
    let long_para = "The annual conference will be held in Berlin this coming September, organizers said today.";
    let short_para = "held in Berlin";
    let doc = format!("<html><body><p>{long_para}</p><p>{short_para}</p></body></html>");
    assert_eq!(text_of(&doc).matches(short_para).count(), 2);
}

#[test]
fn test_baseline_article_nested_not_duplicated() {
    let inner = "Inner article content sentence repeated to build a properly long body text here. ".repeat(3);
    let doc = format!("<html><body><article>Outer wrapper. <article>{inner}</article></article></body></html>");
    assert_eq!(text_of(&doc).matches(inner.trim()).count(), 1);
}

#[test]
fn test_baseline_schema_properties() {
    let recipe = json!({
        "@type": "Recipe",
        "recipeInstructions": [
            {"@type": "HowToStep", "text": "Mix the flour with sugar and butter until the dough is smooth and pliable in texture."},
            {"@type": "HowToStep", "text": "Bake for thirty five minutes at one hundred eighty degrees until golden brown on top."},
        ],
    });
    let result = text_of(&jsonld_doc(&recipe.to_string(), ""));
    assert!(result.contains("Mix the flour") && result.contains("Bake for thirty five minutes"));

    let str_recipe = json!({
        "@type": "Recipe",
        "recipeInstructions": [
            "Combine all the dry ingredients thoroughly in a large mixing bowl before adding any liquids.",
            "Pour the batter into the tin and bake until a skewer inserted in the centre comes out clean.",
        ],
    });
    let result = text_of(&jsonld_doc(&str_recipe.to_string(), ""));
    assert!(result.contains("Combine all the dry ingredients") && result.contains("Pour the batter into the tin"));

    let faq = json!({
        "@type": "FAQPage",
        "mainEntity": [{
            "@type": "Question",
            "name": "How?",
            "acceptedAnswer": {
                "@type": "Answer",
                "text": "This is the accepted answer to the question, written with a comfortable amount of words to pass the one hundred character gate.",
            },
        }],
    });
    assert!(text_of(&jsonld_doc(&faq.to_string(), "")).contains("This is the accepted answer"));
}

#[test]
fn test_baseline_discourse_preload() {
    let topic = json!({"post_stream": {"posts": [
        {"cooked": "<p>First forum post with a good amount of substantive discussion content in it.</p>"},
        {"cooked": "<p>Second forum post continuing the thread with more useful information for everyone.</p>"},
    ]}})
    .to_string();
    let preloaded = escape(&json!({"site_settings": "ignored", "topic_12": topic}).to_string());
    let doc = format!(r#"<html><body><div id="data-preloaded" data-preloaded="{preloaded}"></div></body></html>"#);
    let result = text_of(&doc);
    assert!(result.contains("First forum post") && result.contains("Second forum post"));
    assert!(!result.contains("<p>"));
}

#[test]
fn test_baseline_discourse_preload_malformed() {
    let para = "Real paragraph content that should be extracted by the paragraph strategy, comfortably long enough for the gate.";
    let not_a_dict = escape(&json!({"topic_12": r#"["not", "a", "dict"]"#}).to_string());
    for preloaded in ["[]", r#""just a string""#, not_a_dict.as_str()] {
        let doc = format!(
            r#"<html><body><div id="data-preloaded" data-preloaded="{preloaded}"></div><p>{para}</p></body></html>"#
        );
        assert!(text_of(&doc).contains(para), "{preloaded}");
    }
}

#[test]
fn test_baseline_howto() {
    let step_text = "Measure the table and add the overhang you want on every side before cutting any fabric at all.";
    let howto = json!({
        "@type": "HowTo",
        "step": [{
            "@type": "HowToSection",
            "itemListElement": {"@type": "HowToDirection", "text": format!("{step_text} Then hem the edges neatly all around the cloth.")},
        }],
    });
    assert!(text_of(&jsonld_doc(&howto.to_string(), "")).contains(step_text));
    let both = json!({
        "@type": "HowTo",
        "step": [{
            "@type": "HowToStep",
            "text": "Own step text: preheat the oven to a moderate temperature first.",
            "itemListElement": [{"@type": "HowToDirection", "text": "Set the dial to one hundred and eighty degrees."}],
        }],
    });
    let result = text_of(&jsonld_doc(&both.to_string(), ""));
    assert!(result.contains("preheat the oven") && result.contains("one hundred and eighty"));
}

#[test]
fn test_baseline_element_input_not_mutated() {
    let doc = format!(
        "<html><body><aside>side text</aside><p>{}</p></body></html>",
        "Real paragraph content on the page. ".repeat(4)
    );
    let mut dom = Dom::new();
    let tree = fromstring(&mut dom, &doc).unwrap();
    let (_, text, _) = baseline_tree(&mut dom, tree);
    assert!(text.contains("Real paragraph content"));
    assert!(!text.contains("side text"));
    assert!(!dom.iter_tags(tree, &["aside"]).is_empty());
}

#[test]
fn test_baseline_article_dominance() {
    let main = "Main article content sentence repeated to build a properly dominant body. ".repeat(8);
    let teaser = "Related article teaser text that comfortably exceeds the length gate....";
    let doc =
        format!("<html><body><article>{main}</article><article>{teaser}{}</article></body></html>", &teaser[..40]);
    let result = text_of(&doc);
    assert!(result.contains("Main article content"));
    assert!(!result.contains("Related article teaser"));

    let post = |i: usize| {
        format!("Forum post number {i} with a comparable amount of discussion text in every single post here.")
    };
    let doc2 = format!(
        "<html><body>{}</body></html>",
        (0..3).map(|i| format!("<article>{}</article>", post(i))).collect::<String>()
    );
    let result2 = text_of(&doc2);
    assert!((0..3).all(|i| result2.contains(&post(i))));
}

#[test]
fn test_baseline_minified_block_boundaries() {
    let sentence =
        |i: usize| format!("Sentence number {i} of the notice, long enough to clear the content length gate.");
    let blocks: String = (0..3).map(|i| format!("<p>{}</p>", sentence(i))).collect();
    for doc in [
        format!("<html><body><article><h1>Notice Title</h1>{blocks}</article></body></html>"),
        format!("<html><body><div><p>{}<br/>{}</p>{blocks}</div></body></html>", sentence(0), sentence(1)),
    ] {
        let result = text_of(&doc);
        assert!(!result.contains("notice.Sentence"));
        assert!(!result.contains("TitleSentence"));
        assert!(result.contains(&sentence(1)));
    }
    let body = escape(&blocks).replace("&#x27;", "'");
    let doc =
        format!(r#"<html><body><script type="application/ld+json">{{"articleBody": "{body}"}}</script></body></html>"#);
    let result = text_of(&doc);
    assert!(!result.contains("notice.Sentence"));
    assert!(result.contains(&sentence(1)));
}

#[test]
fn test_baseline_drops_interface_controls() {
    let page = concat!(
        r##"<html><body><div id="root"><a class="_15b415a0b751201d-skipLink" href="#nav">Skip to navigation</a>"##,
        r##"<a class="skip-link screen-reader-text" href="#content">Skip to content</a>"##,
        r#"<header class="site-header"><nav><a href="/">Home</a><a href="/markets">Markets</a></nav>"#,
        r#"<button aria-label="Log in">Log in</button></header>"#,
        r#"<article id="content"><h1>Bonus episode</h1>"#,
        r#"<div data-testid="ArticleTools"><button class="print">Print article</button><button>Save</button>"#,
        r#"<div role="tooltip"><button>Log in</button> or <a href="/subscribe">Subscribe</a> to save article</div>"#,
        r#"<a href="mailto:?subject=Bonus episode">Email</a>"#,
        r#"<a href="http://www.linkedin.com/shareArticle?mini=true&amp;url=x">LinkedIn</a>"#,
        r#"<a href="https://twitter.com/share?url=x">Twitter</a>"#,
        r#"<a href="https://www.facebook.com/sharer/sharer.php?u=x">Facebook</a>"#,
        r#"<a href="https://x.com/intent/tweet?text=x">X</a></div>"#,
        "<p>This week, a special bonus episode recorded live at the lunch with two columnists.</p>",
        r#"<p>Write to <a href="mailto:editor@example.com">the editor</a>.</p>"#,
        "</article></div></body></html>"
    );
    let text = text_of(page);
    for chrome in
        ["Skip to", "Print article", "Save", "Log in", "Subscribe", "LinkedIn", "Twitter", "Facebook", "Markets"]
    {
        assert!(!text.contains(chrome), "{chrome}");
    }
    assert!(text.contains("special bonus episode"));
    assert!(text.contains("the editor"));
}

#[test]
fn test_baseline_keeps_a_control_that_swallowed_the_page() {
    let prose = "Many of this season's trends will keep working as the temperature drops, with tights. ".repeat(6);
    let page = format!(
        r#"<html><body><header role="banner"><button class="menu-button">Menu<div><p>{prose}</p><p>{prose}</p></div></button></header></body></html>"#
    );
    assert!(text_of(&page).contains("temperature drops"));
}

#[test]
fn test_html2txt() {
    let mydoc = "<html><body>Here is the body text</body></html>";
    assert_eq!(html2txt(mydoc, true), "Here is the body text");
    let mut dom = Dom::new();
    let tree = fromstring(&mut dom, mydoc).unwrap();
    assert_eq!(html2txt_tree(&mut dom, tree, true), "Here is the body text");
    assert_eq!(html2txt("", true), "");
    assert_eq!(html2txt("123", true), "");
    assert_eq!(html2txt("<html></html>", true), "");
    assert_eq!(html2txt("<html><body/></html>", true), "");
    assert_eq!(html2txt("<html><body><style>font-size: 8pt</style><p>ABC</p></body></html>", true), "ABC");
    let minified = "<html><body><p>First block.</p><p>Second block.</p><h2>Heading</h2>line<br>break</body></html>";
    assert_eq!(html2txt(minified, true), "First block. Second block. Heading line break");
    assert_eq!(html2txt("<html><body><div>a<p>b</p></div></body></html>", true), "a b");
    assert_eq!(html2txt("<html><body><p>Hyper<b>link</b></p></body></html>", true), "Hyperlink");
    let tree = fromstring(&mut dom, "<html><body><aside>side</aside><p>content</p></body></html>").unwrap();
    assert_eq!(html2txt_tree(&mut dom, tree, true), "content");
    assert!(dom.text_content(tree).contains("side"));
    let tree = fromstring(&mut dom, "<div><p>bare element text</p></div>").unwrap();
    assert_eq!(html2txt_tree(&mut dom, tree, true), "bare element text");
    let feed = concat!(
        r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom"><title>Feed title</title>"#,
        "<entry><title>Entry one</title><summary>Summary one</summary></entry>",
        "<entry><title>Entry two</title><summary>Summary two</summary></entry></feed>"
    );
    assert_eq!(html2txt(feed, true), "");
    let invisible =
        "<html><body><svg><title>Icon name</title></svg><template><p>markup</p></template><p>visible</p></body></html>";
    assert_eq!(html2txt(invisible, true), "visible");
    let tree = fromstring(&mut dom, "<html><body><p>before\x01after visible text</p></body></html>").unwrap();
    assert_eq!(html2txt_tree(&mut dom, tree, true), "beforeafter visible text");
}

#[test]
fn test_baseline_discourse_invalid_posts_falls_back() {
    let para = "Real paragraph content that should be extracted by the paragraph strategy, comfortably long enough for the gate.";
    for posts in [json!(null), json!(42), json!(true), json!("not a post list"), json!({"cooked": "not a post list"})] {
        let topic = json!({"post_stream": {"posts": posts}}).to_string();
        let preloaded = escape(&json!({"topic_12": topic}).to_string());
        let doc = format!(
            r#"<html><body><div id="data-preloaded" data-preloaded="{preloaded}"></div><p>{para}</p></body></html>"#
        );
        assert!(text_of(&doc).contains(para));
    }
}

#[test]
fn test_baseline_discourse_invalid_posts_keeps_other_topics() {
    let post = "A valid forum post with enough substantive discussion to pass the minimum content length gate without any fallback.";
    let preloaded = escape(
        &json!({
            "topic_12": json!({"post_stream": {"posts": null}}).to_string(),
            "topic_13": json!({"post_stream": {"posts": [{"cooked": post}]}}).to_string(),
        })
        .to_string(),
    );
    let doc = format!(r#"<html><body><div id="data-preloaded" data-preloaded="{preloaded}"></div></body></html>"#);
    assert!(text_of(&doc).contains(post));
}

#[test]
fn test_html2txt_content_before_html() {
    // content before the <html> tag, e.g. PHP warnings, must not hide the page (#1211)
    let page = "<html><head><title>Title</title></head><body><p>Body text</p></body></html>";
    for prefix in ["<br />\n<b>Warning</b>: Undefined variable $x<br />\n", "<div>x</div>", "x <b>y</b>"] {
        let text = html2txt(format!("{prefix}{page}"), true);
        assert!(text.ends_with("Body text"), "{prefix:?}: {text:?}");
    }
    // controls: a regular page and an Atom feed are unchanged
    assert!(html2txt(page, true).ends_with("Body text"));
    let feed = r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom"><title>t</title><entry><title>e</title></entry></feed>"#;
    assert_eq!(html2txt(feed, true), "");
}

#[test]
fn test_html2txt_clean() {
    // asides, footers and cookie banners are only kept with clean=false
    for boilerplate in [
        "<aside>side</aside>",
        "<footer>side</footer>",
        r#"<div class="footer">side</div>"#,
        r#"<div id="cookie-banner">side</div>"#,
    ] {
        let page = format!("<html><body><p>content</p>{boilerplate}</body></html>");
        assert_eq!(html2txt(&page, true), "content", "{boilerplate}");
        assert_eq!(html2txt(&page, false), "content side", "{boilerplate}");
    }
}
