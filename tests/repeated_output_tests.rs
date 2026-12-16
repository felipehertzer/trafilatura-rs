//! The fork's `tests/repeated_output_tests.py`: synthetic pages where every word is unique, so
//! any word repeated in the output is a duplicate.
//!
//! Each parametrized Python test is one Rust test per block (or per parameter that splits the
//! cases evenly), looping over the same product of parameters and reporting every failing case.

mod common;

use std::collections::HashMap;
use std::fmt::Write;
use std::sync::LazyLock;

use regex::Regex;
use trafilatura::{Args, Format};

/// Each @ becomes a unique word.
const INLINE: &[(&str, &str)] = &[
    ("a", r#"<a href="/x">@ @</a>"#),
    ("b", "<b>@ @</b>"),
    ("br", "<br/>"),
    ("code", "<code>@</code>"),
    ("em", "<em>@ @</em>"),
    ("img", r#"<img src="/x.png" alt="@ @"/>"#),
    ("span", "<span>@ @</span>"),
    ("sup", "<sup>@</sup>"),
    ("a_code", r#"<a href="/x"><code>@</code></a>"#),
    ("b_code", "<b><code>@</code></b>"),
];

/// {} is replaced by a run of text with inline elements.
const BLOCKS: &[(&str, &str)] = &[
    ("p", "<p>{}</p>"),
    ("div", "<div>{}</div>"),
    ("span_p", r#"<span data-as="p">{}</span>"#),
    ("span_p_holds_p", r#"<span data-as="p">{}<p>{}</p></span>@ @ @"#),
    ("span_p_then_p", r#"<span data-as="p">{}</span><p>{}</p>@ @ @"#),
    ("li", "<ul><li>{}</li><li>{}</li></ul>@ @ @"),
    ("nested_li", "<ul><li>{}<ul><li>{}</li><li>@ @ @</li></ul></li></ul>"),
    ("p_in_li", "<ul><li><p>{}</p></li><li>@ @</li></ul>@ @ @"),
    ("table_in_li", "<ul><li>@ @<table><tr><td>{}</td></tr></table></li></ul>@ @ @"),
    ("blockquote_in_li", "<ul><li><blockquote><p>{}</p></blockquote>@ @ @</li><li>@ @</li></ul>@ @ @"),
    ("ol", "<ol><li>{}</li><li>@ @ @</li></ol>@ @ @"),
    ("table", "<table><tr><th>@</th><th>@</th></tr><tr><td>{}</td><td>@ @</td></tr></table>@ @ @"),
    (
        "table_in_td",
        "<table><tr><td><table><tr><td>{}</td><td>@ @</td></tr></table>@ @ @</td><td>@ @</td></tr></table>@ @ @",
    ),
    ("caption", "<table><caption><p>{}</p></caption><tr><td>@ @</td><td>@ @</td></tr></table>@ @ @"),
    ("blockquote", "<blockquote><p>{}</p></blockquote>@ @ @"),
    ("pre", "<p>{}</p><pre>@ @ @</pre>@ @ @"),
    ("figure", r#"<figure><img src="/f.png" alt="@ @"/><figcaption>{}</figcaption></figure>@ @ @"#),
    ("figure_then_p", r#"<figure><img src="/f.png" alt="@ @"/><figcaption>{}</figcaption></figure>@ @ @<p>{}</p>"#),
    ("hidden", ""),
    ("h2", "<h2>@ @ {}</h2>@ @ @"),
];

/// The hidden block: a paragraph, then sixty words in a hidden div.
static HIDDEN: LazyLock<String> =
    LazyLock::new(|| format!("<p>{{}}</p><div style='display:none'>{}</div>", "@ ".repeat(60)));

const WRAPPERS: &[(&str, &str)] = &[
    ("bare", "{}"),
    ("nested", r#"<div class="page"><div class="col"><main><div class="content">{}</div></main></div></div>"#),
    ("article", "<main id='content'><article>{}</article><p>@ @ @</p></main>"),
    ("comments", ""),
];

/// The comments wrapper: an article, then a comment list holding the block.
static COMMENTS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "<main id='content'><article><p>{}</p></article>\
         <div id='comments'><ol class='commentlist'><li class='comment'>{{}}</li></ol></div></main>",
        "@ ".repeat(30)
    )
});

const CONFIGS: &[&str] = &["markdown", "recall", "precision", "fast", "fast_recall"];

/// The keyword arguments of a configuration.
fn config(name: &str) -> impl FnOnce(&mut Args) + '_ {
    move |args: &mut Args| match name {
        "markdown" => {
            args.output_format = Format::Markdown;
            args.include_formatting = Some(true);
            args.include_links = true;
            args.include_images = true;
        }
        "recall" => args.favor_recall = true,
        "precision" => args.favor_precision = true,
        "fast" => args.fast = true,
        "fast_recall" => {
            args.fast = true;
            args.favor_recall = true;
        }
        "" => {}
        other => panic!("unknown configuration {other}"),
    }
}

static FILLER: LazyLock<String> = LazyLock::new(|| format!("<p>{}</p>", "@ ".repeat(25)).repeat(3));

type Key = (&'static str, &'static str, bool, &'static str, &'static str);

/// Precision drops these short pages entirely, which would make the test pass vacuously.
const EMPTY: &[Key] = &[
    ("span_p", "a", true, "nested", "precision"),
    ("li", "a", true, "nested", "precision"),
    ("nested_li", "a", true, "bare", "precision"),
    ("nested_li", "a", true, "nested", "precision"),
];

static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"w\d+x").unwrap());

/// The numbered words of the output, or the first five repeated ones.
fn unique_words(result: &str) -> Result<Vec<String>, Vec<String>> {
    let words: Vec<String> = WORD.find_iter(result).map(|found| found.as_str().to_owned()).collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut order = Vec::new();
    for word in &words {
        let count = counts.entry(word).or_insert(0);
        *count += 1;
        if *count == 2 {
            order.push(word.clone());
        }
    }
    if order.is_empty() { Ok(words) } else { Err(order.into_iter().take(5).collect()) }
}

/// Each @ of the body a word of its own, in a page.
fn number(body: &str) -> String {
    let page = format!("<html><body>{body}</body></html>");
    let mut out = String::with_capacity(page.len() * 2);
    let mut id = 0;
    for ch in page.chars() {
        if ch == '@' {
            let _ = write!(out, "w{id}x");
            id += 1;
        } else {
            out.push(ch);
        }
    }
    out
}

fn lookup(table: &[(&'static str, &'static str)], key: &str) -> &'static str {
    table.iter().find(|(name, _)| *name == key).map(|(_, value)| *value).unwrap()
}

fn page(block: &str, inline: &str, wrapper: &str, short: bool) -> String {
    let inline = lookup(INLINE, inline);
    let run = format!("@ @ @ @ {inline} @ @ @ {inline} @ @ @ @.");
    let template = if block == "hidden" { HIDDEN.as_str() } else { lookup(BLOCKS, block) };
    let mut body = template.replace("{}", &run);
    if !short {
        body = format!("{}{body}{}", *FILLER, *FILLER);
    }
    let wrapper = if wrapper == "comments" { COMMENTS.as_str() } else { lookup(WRAPPERS, wrapper) };
    number(&wrapper.replace("{}", &body))
}

/// `test_no_repeated_words` for every case of a block.
fn no_repeated_words(block: &'static str) {
    let mut failures = Vec::new();
    for (inline, _) in INLINE {
        for short in [false, true] {
            for (wrapper, _) in WRAPPERS {
                for config_name in CONFIGS {
                    let key: Key = (block, inline, short, wrapper, config_name);
                    let result = common::extract(&page(block, inline, wrapper, short), config(config_name));
                    let outcome = if EMPTY.contains(&key) {
                        match &result {
                            None => Ok(()),
                            Some(text) => Err(format!("expected None, got {text:?}")),
                        }
                    } else {
                        match result.as_deref() {
                            None | Some("") => Err(format!("no result: {result:?}")),
                            Some(text) => {
                                unique_words(text).map(|_| ()).map_err(|repeated| format!("repeated {repeated:?}"))
                            }
                        }
                    };
                    if let Err(error) = outcome {
                        failures.push(format!("{key:?}: {error}"));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{} failing cases:\n{}", failures.len(), failures.join("\n"));
}

macro_rules! block_tests {
    ($($name:ident => $block:literal),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                no_repeated_words($block);
            }
        )*
    };
}

block_tests! {
    no_repeated_words_p => "p",
    no_repeated_words_div => "div",
    no_repeated_words_span_p => "span_p",
    no_repeated_words_span_p_holds_p => "span_p_holds_p",
    no_repeated_words_span_p_then_p => "span_p_then_p",
    no_repeated_words_li => "li",
    no_repeated_words_nested_li => "nested_li",
    no_repeated_words_p_in_li => "p_in_li",
    no_repeated_words_table_in_li => "table_in_li",
    no_repeated_words_blockquote_in_li => "blockquote_in_li",
    no_repeated_words_ol => "ol",
    no_repeated_words_table => "table",
    no_repeated_words_table_in_td => "table_in_td",
    no_repeated_words_caption => "caption",
    no_repeated_words_blockquote => "blockquote",
    no_repeated_words_pre => "pre",
    no_repeated_words_figure => "figure",
    no_repeated_words_figure_then_p => "figure_then_p",
    no_repeated_words_hidden => "hidden",
    no_repeated_words_h2 => "h2",
}

#[test]
fn every_block_is_tested() {
    assert_eq!(BLOCKS.len(), 20);
}

/// A sidebar holding most of the text trips the over-pruning guard, recovery still skips
/// consumed elements.
#[test]
fn over_pruned_page_not_repeated() {
    let mut failures = Vec::new();
    for config_name in ["markdown", "precision"] {
        for wrapper in ["nested", "article"] {
            for block in ["p_in_li", "blockquote_in_li", "table_in_li"] {
                let html = page(block, "br", wrapper, true).replace("</body>", &format!("{}</body>", *SIDEBAR));
                let result = common::extract(&html, config(config_name));
                match result.as_deref() {
                    None | Some("") => failures.push(format!("{block} {wrapper} {config_name}: no result")),
                    Some(text) => match unique_words(text) {
                        Ok(words) if !words.is_empty() => {}
                        Ok(_) => failures.push(format!("{block} {wrapper} {config_name}: no numbered words")),
                        Err(repeated) => {
                            failures.push(format!("{block} {wrapper} {config_name}: repeated {repeated:?}"))
                        }
                    },
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A non-div frame holding a single formatted text run must not lose it to a sidebar.
#[test]
fn inline_only_frame_kept() {
    let mut failures = Vec::new();
    for frame in ["article", "main"] {
        for inline in ["a", "b", "code", "em"] {
            let inline_markup = lookup(INLINE, inline);
            let run = format!("{inline_markup} @ @ @ {inline_markup} @ @ @ @. ").repeat(3);
            let html = number(&format!("<{frame}>{run}</{frame}><div>{}</div>", *FILLER));
            match common::extract(&html, config("markdown")).as_deref() {
                Some(text) if !text.is_empty() && text.contains("w0x") => {}
                other => failures.push(format!("{frame} {inline}: {other:?}")),
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The frame's own text before its first child is part of the content (Blogger post bodies).
#[test]
fn frame_lead_text_kept() {
    let mut failures = Vec::new();
    for config_name in CONFIGS {
        for child in ["<br/>", "<p>@ @ @ @ @ @ @ @ @ @.</p>"] {
            let sentence = "@ @ @ @ @ @ @ @ @ @. ".repeat(3);
            let body = format!(r#"<div class="post-body entry-content">{sentence}{child}{}</div>"#, *FILLER);
            match common::extract(&number(&body), config(config_name)).as_deref() {
                None | Some("") => failures.push(format!("{config_name} {child}: no result")),
                Some(text) => match unique_words(text) {
                    Ok(words) if words.first().map(String::as_str) == Some("w0x") => {}
                    Ok(words) => failures.push(format!("{config_name} {child}: starts with {:?}", words.first())),
                    Err(repeated) => failures.push(format!("{config_name} {child}: repeated {repeated:?}")),
                },
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Replies of a captured comment list appear once, even when the article is too short.
#[test]
fn short_article_comment_list_not_repeated() {
    let mut failures = Vec::new();
    for config_name in ["", "fast", "recall", "precision"] {
        for (tag, class) in [("ol", "commentlist"), ("ul", "comment-list")] {
            let replies = format!("<li><p>{}</p></li>", "@ ".repeat(25)).repeat(8);
            let body =
                format!("<article><p>@ @ @ @ @ @ @ @ @ @.</p></article><{tag} class='{class}'>{replies}</{tag}>");
            let expected = body.matches('@').count();
            match common::extract(&number(&body), config(config_name)).as_deref() {
                None | Some("") => failures.push(format!("{config_name:?} {tag}: no result")),
                Some(text) => match unique_words(text) {
                    Ok(words) if words.len() == expected => {}
                    Ok(words) => failures.push(format!("{config_name:?} {tag}: {} words of {expected}", words.len())),
                    Err(repeated) => failures.push(format!("{config_name:?} {tag}: repeated {repeated:?}")),
                },
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Recovery keeps formatting, missing outside text and distinct source occurrences.
#[test]
fn recovered_inline_content_kept_once() {
    for (run, expected) in [
        (
            "Mira builds <b><code>sampleAlpha</code></b> inside <b><code>sampleBeta</code></b> today.",
            "Mira builds **`sampleAlpha`** inside **`sampleBeta`** today.",
        ),
        (
            "Useful <a href='/guide'><code>guideMarker</code></a> inside prose remains linked.",
            "Useful [`guideMarker`](/guide) inside prose remains linked.",
        ),
        (
            "Mira builds <b><code>sampleAlpha</code></b> inside <b><code>sampleAlpha</code></b> today.",
            "Mira builds **`sampleAlpha`** inside **`sampleAlpha`** today.",
        ),
    ] {
        let html = number(&format!(
            "<main id='content'><article><div>{run}</div></article><p>Outside marker stays.</p></main>"
        ));
        for fast in [false, true] {
            let result = common::extract(&html, |args| {
                config("markdown")(args);
                args.fast = fast;
            });
            assert_eq!(result, Some(format!("{expected}\n\nOutside marker stays.")), "{run} fast={fast}");
        }
    }
}

/// A recovered container leaves out the text the main pass already took and keeps the rest.
#[test]
fn recovered_container_not_repeated() {
    let containers = [
        (
            "Install the package with <code>pip install foo</code> and then run <code>foo --help</code> to start.\
             <p>The <code>--verbose</code> flag prints every step.</p>",
            vec![
                "Install the package with",
                "pip install foo and then run foo --help to start.",
                "The --verbose flag prints every step.",
            ],
        ),
        (
            "<span>Opening hours: Monday to Friday<br/>Saturday until noon<br/>Closed on Sundays.</span>\
             <p>Call us for appointments<br/>or write an email.</p>",
            vec![
                "Opening hours: Monday to Friday",
                "Saturday until noon",
                "Closed on Sundays.",
                "Call us for appointments",
                "or write an email.",
            ],
        ),
    ];
    for (content, lines) in containers {
        for tail in ["", "Parking is free for customers."] {
            let html = number(&format!("<main><div class='content'>{content}{tail}</div></main>"));
            let result = common::extract(&html, config("recall")).unwrap_or_default();
            let mut expected_lines = lines.clone();
            expected_lines.push(tail);
            assert_eq!(
                counter(result.split_whitespace()),
                counter(expected_lines.join(" ").split_whitespace()),
                "{content} {tail:?}: {result}"
            );
        }
    }
}

/// An image block outside the frame is not recovered when the image is already in the output.
#[test]
fn recovered_image_not_repeated() {
    let img = r#"<img src="/a.png" alt="alpha chart"/>"#;
    let html = number(&format!("<article><p>Short intro text here.</p><p>{img}</p></article><p>{img}</p>"));
    for favor_recall in [false, true] {
        let result = common::extract(&html, |args| {
            args.output_format = Format::Markdown;
            args.include_images = true;
            args.favor_recall = favor_recall;
        })
        .unwrap_or_default();
        assert_eq!(result.matches("a.png").count(), 1, "favor_recall={favor_recall}: {result}");
    }
}

static LOOSE_TEXT: LazyLock<String> = LazyLock::new(|| {
    (0..8).map(|i| format!("Loose sentence {i} goes on with new words.")).collect::<Vec<_>>().join(" ")
});

static WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").unwrap());

/// The count of each word (`\w+`) of a text.
fn word_counts(text: &str) -> HashMap<String, usize> {
    counter(WORDS.find_iter(text).map(|found| found.as_str()))
}

fn counter<'a>(items: impl Iterator<Item = &'a str>) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for item in items {
        *counts.entry(item.to_owned()).or_insert(0) += 1;
    }
    counts
}

/// A recovered container leaves out a frame the main pass emitted whole and keeps the words around
/// it apart.
#[test]
fn recovered_container_around_consumed_frame() {
    let article = "<article><blockquote><img src='/pic.jpg' alt='pic'/></blockquote><p>Short body.</p><p>Some <code>x()</code> here</p></article>";
    let html = number(&format!("<main><div>Lead text.{article}{}</div></main>", *LOOSE_TEXT));
    let result = common::extract(&html, |args| {
        args.output_format = Format::Markdown;
        args.fast = true;
        args.favor_recall = true;
        args.include_images = true;
    })
    .unwrap_or_default();
    assert_eq!(result.matches("pic.jpg").count(), 1, "{result}");
    assert!(result.contains("Lead text. Loose sentence 0"), "{result}");
}

/// A container text equal to an unrelated emitted string is not taken for a copy of it.
#[test]
fn recovered_container_keeps_text_matching_other_output() {
    let html =
        number(&format!("<main><div>Yes<article><code>Yes</code><p>Body.</p></article> {}</div></main>", *LOOSE_TEXT));
    let result = common::extract(&html, |args| {
        args.fast = true;
        args.favor_recall = true;
    })
    .unwrap_or_default();
    assert_eq!(word_counts(&result).get("Yes"), Some(&2), "{result}");
}

/// A tail passed on to a removed sibling during recovery is kept, the emitted text is not repeated.
#[test]
fn recovered_container_keeps_moved_tail() {
    let article = "<article><code>x</code><p>Body <b>bold</b>.</p> Tail marker.</article>";
    for before in [false, true] {
        let content = if before { format!("{}{article}", *LOOSE_TEXT) } else { format!("{article}{}", *LOOSE_TEXT) };
        let html = number(&format!("<main><div>{content}</div></main>"));
        let result = common::extract(&html, |args| {
            args.fast = true;
            args.favor_recall = true;
            args.include_formatting = Some(true);
        })
        .unwrap_or_default();
        let words = word_counts(&result);
        assert_eq!(words.get("marker"), Some(&1), "before={before}: {result}");
        assert_eq!(words.get("Body"), Some(&1), "before={before}: {result}");
    }
}

/// The tail of a block the main pass moved into the output is not recovered again.
#[test]
fn recovered_container_drops_moved_block_tail() {
    let article = "<article><p>Short intro.</p><div>Div text that stays as it is.</div>Tail after the block.</article>";
    let html = number(&format!("<main><div>{}{article}</div></main>", *LOOSE_TEXT));
    let result = common::extract(&html, config("recall")).unwrap_or_default();
    assert_eq!(word_counts(&result).get("Tail"), Some(&1), "{result}");
}

/// A quoted post in a thread list, followed by a reply with only a heading, is not recovered twice.
#[test]
fn recovered_forum_post_kept_once() {
    let html = number(
        "<div><ol><li><div><div class='content'><div><blockquote>\
         Hello, can anyone advise me on this? I need help with the setup.<br/>\
         It would be great if you could point me to a free tool. Thanks\
         </blockquote></div></div></div></li><li><div><h2>Re:</h2></div></li></ol></div>",
    );
    for fast in [false, true] {
        let result = common::extract(&html, |args| {
            args.fast = fast;
            args.favor_recall = true;
        })
        .unwrap_or_default();
        assert_eq!(result.matches("point me to a free tool").count(), 1, "fast={fast}: {result}");
        assert_eq!(result.matches("I need help with the setup").count(), 1, "fast={fast}: {result}");
    }
}

/// The text the main pass took still counts when recovery decides to prune boilerplate.
#[test]
fn recovery_prunes_with_consumed_text() {
    let links: String = (0..8).map(|j| format!("<li><a href='/{j}'>Link {j}</a></li>")).collect();
    let widgets: String = (0..6).map(|i| format!("<li><h2>Widget {i}</h2><ul>{links}</ul></li>")).collect();
    let html = number(&format!(
        "<div id='content'><div class='post'><h2>Title of the post</h2>\
         <p>First short line of the post, with a few more words.</p><p>Second short line of the post.</p>\
         <p>Third line.</p></div></div><div id='sidebar'><ul>{widgets}</ul><p>Sidebar note on this site.</p></div>"
    ));
    for fast in [false, true] {
        let result = common::extract(&html, |args| {
            args.fast = fast;
            args.favor_precision = true;
        })
        .unwrap_or_default();
        assert!(result.contains("Third line."), "fast={fast}: {result}");
        assert!(!result.contains("Sidebar note"), "fast={fast}: {result}");
    }
}

static SIDEBAR: LazyLock<String> = LazyLock::new(|| {
    let paragraphs: String = (0..480)
        .step_by(40)
        .map(|start| format!("<p>{}</p>", (start..start + 40).map(|n| format!("s{n}x")).collect::<Vec<_>>().join(" ")))
        .collect();
    format!("<div class='sidebar'>{paragraphs}</div>")
});
