//! The fork's `tests/repeated_output_tests.py`: synthetic pages where every word is unique, so
//! any word repeated in the output is a duplicate.
//!
//! Each parametrized Python test is one Rust test per block (or per parameter that splits the
//! cases evenly), looping over the same product of parameters and reporting every failing case.
//! The strict xfail cases of `KNOWN_DUPLICATES` must still repeat words: a case that stops
//! repeating them fails, as an XPASS fails under `strict=True`.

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
];

const CONFIGS: &[&str] = &["markdown", "recall", "precision"];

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

const MOVED: &str = "moved block re-emitted by recall recovery";
const NESTED_CODE: &str = "code nested in an inline re-emitted by recovery";

static KNOWN_DUPLICATES: LazyLock<HashMap<Key, &'static str>> = LazyLock::new(|| {
    let mut known = HashMap::new();
    for block in ["span_p_holds_p", "span_p_then_p"] {
        for (inline, _) in INLINE {
            if !matches!(*inline, "a" | "a_code") {
                known.insert((block, *inline, true, "nested", "recall"), MOVED);
            }
        }
    }
    for inline in ["b", "em", "img", "span", "sup"] {
        known.insert(("figure_then_p", inline, true, "nested", "recall"), MOVED);
    }
    for (block, inline, wrapper) in [
        ("div", "b_code", "nested"),
        ("div", "b_code", "article"),
        ("span_p", "a_code", "article"),
        ("span_p", "b_code", "nested"),
        ("span_p", "b_code", "article"),
        ("span_p_holds_p", "a_code", "article"),
        ("span_p_holds_p", "b_code", "article"),
        ("span_p_then_p", "a_code", "article"),
        ("span_p_then_p", "b_code", "article"),
    ] {
        known.insert((block, inline, true, wrapper, "markdown"), NESTED_CODE);
    }
    known.insert(("blockquote", "a_code", true, "article", "precision"), "dropped blockquote, its tail emitted twice");
    known
});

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
    number(&lookup(WRAPPERS, wrapper).replace("{}", &body))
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
                    match (KNOWN_DUPLICATES.get(&key), outcome) {
                        (None, Ok(())) => {}
                        (None, Err(error)) => failures.push(format!("{key:?}: {error}")),
                        // strict xfail: only repeated words may fail it
                        (Some(_), Err(error)) if error.starts_with("repeated") => {}
                        (Some(reason), Err(error)) => {
                            failures.push(format!("{key:?} ({reason}): failed otherwise: {error}"))
                        }
                        (Some(reason), Ok(())) => {
                            failures.push(format!("{key:?} ({reason}): XPASS, no longer repeats"))
                        }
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
                let mut token = 0;
                let mut sidebar = String::from("<div class='sidebar'>");
                for _ in 0..12 {
                    let words: Vec<String> = (0..40)
                        .map(|_| {
                            token += 1;
                            format!("s{}x", token - 1)
                        })
                        .collect();
                    let _ = write!(sidebar, "<p>{}</p>", words.join(" "));
                }
                sidebar.push_str("</div>");
                let html = page(block, "br", wrapper, true).replace("</body>", &format!("{sidebar}</body>"));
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
