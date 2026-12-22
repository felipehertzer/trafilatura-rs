# trafilatura-rs

The main text, comments and metadata of a web page, without the menus, ads and footers around them. It is a Rust port
of [a fork](https://github.com/felipehertzer/trafilatura) of [trafilatura](https://github.com/adbar/trafilatura), and
it is measured on the same pages with the same checks.

## Library

```rust
use trafilatura::{Format, Options, extract};

let html = r#"<html><head><title>Council opens library</title></head><body>
    <nav><a href="/">Home</a> <a href="/news">News</a></nav>
    <article><h1>Council opens library</h1>
    <p>The city council opened the new library on Monday, two years after the old building closed.</p>
    <p>It holds forty thousand books and stays open until nine in the evening on weekdays.</p></article>
    <footer>Copyright 2026</footer></body></html>"#;
let options = Options { format: Format::Markdown, ..Options::default() };
let text = extract(html, &options, &[], None).unwrap();

assert!(text.contains("The city council opened the new library"));
assert!(!text.contains("Copyright"));
```

- `extract` returns the text as plain text, Markdown, HTML, JSON, CSV, XML or XML-TEI.
- `bare_extraction` returns the document itself: the body, the comments and every metadata field.
- `extract_metadata` reads only the metadata: title, author, date, site, categories, tags and more.

Two features are on by default. Turn them off with `default-features = false` for the extraction alone.

| Feature | What it adds |
|---|---|
| `langid` | The language of the text, for `Options::lang`. Without it, the page's declared language decides. |
| `download` | Fetching pages, feeds, sitemaps and `robots.txt`, the crawler, and the command line. |

## Command line

```bash
cargo install --git https://github.com/felipehertzer/trafilatura-rs
trafilatura -u https://example.org/story --markdown --with-metadata
trafilatura < page.html
```

It takes the same options as trafilatura's own command. `trafilatura --help` lists them.

## Tests

```bash
git config core.hooksPath .githooks   # once per clone: formatting, Clippy and the tests before each push
cargo test
```

The accuracy gate runs the extraction on the evaluation pages in `tests/data` and fails if a score drops:

```bash
cargo test --release --test eval_gate_tests -- --ignored eval_gate --exact
```

## Layout

- `src/core.rs` runs an extraction. `main_extractor.rs`, `readability.rs`, `justext.rs` and `baseline.rs` are its stages.
- `src/metadata.rs`, `json_metadata.rs`, `htmldate.rs` and `dateparser.rs` read the metadata.
- `src/downloads.rs`, `feeds.rs`, `sitemaps.rs` and `spider.rs` find and fetch pages.
- `data` holds the language model, the date formats and the TEI schema, compiled into the library.
