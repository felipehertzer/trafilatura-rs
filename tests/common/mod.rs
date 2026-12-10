//! Helpers shared by the ported test files.
#![allow(dead_code)]

pub mod eval;
#[cfg(feature = "download")]
pub mod network;
pub mod server;

use std::collections::HashSet;
use std::fmt::Write;

use serde_json::Value;
use trafilatura::{MetadataOptions, extract_metadata, settings::Document};

/// A JSON-LD script holding `value`.
pub fn script(value: &Value) -> String {
    format!(r#"<script type="application/ld+json">{value}</script>"#)
}

/// The metadata of `html` with a default URL.
pub fn metadata_with_url(html: &str, url: &str) -> Document {
    extract_metadata(html, &MetadataOptions { default_url: Some(url.to_owned()), ..MetadataOptions::default() })
}

/// The metadata of `html`.
pub fn metadata(html: &str) -> Document {
    extract_metadata(html, &MetadataOptions::default())
}

/// The metadata of `html` without the authors named.
pub fn metadata_without(html: &str, blacklist: &[&str]) -> Document {
    let author_blacklist: HashSet<String> = blacklist.iter().map(|name| (*name).to_owned()).collect();
    extract_metadata(html, &MetadataOptions { author_blacklist, ..MetadataOptions::default() })
}

/// The value of a document's field, by its name in the fork (`title`, `categories`...).
pub fn field(document: &Document, name: &str) -> Value {
    let text = |value: &Option<String>| value.as_ref().map_or(Value::Null, |value| Value::String(value.clone()));
    match name {
        "title" => text(&document.title),
        "author" => text(&document.author),
        "url" => text(&document.url),
        "hostname" => text(&document.hostname),
        "description" => text(&document.description),
        "sitename" => text(&document.sitename),
        "date" => text(&document.date),
        "categories" => Value::from(document.categories.clone()),
        "tags" => Value::from(document.tags.clone()),
        "fingerprint" => text(&document.fingerprint),
        "id" => text(&document.id),
        "license" => text(&document.license),
        "language" => text(&document.language),
        "image" => text(&document.image),
        "pagetype" => text(&document.pagetype),
        "text" => text(&document.text),
        "comments" => text(&document.comments),
        "raw_text" => text(&document.raw_text),
        other => panic!("no field {other}"),
    }
}

/// The fork's check_fields: each expected field holds its value.
pub fn check_fields(document: &Document, expected: &Value, case: &str) {
    for (name, value) in expected.as_object().expect("expected fields") {
        assert_eq!(&field(document, name), value, "{case}: {name}");
    }
}

/// The parameters of every case of a test of a fork test file, in collection order.
pub fn cases(file: &str, test: &str) -> Vec<(String, Value)> {
    let path = format!("{}/tests/data/params/{file}.json", env!("CARGO_MANIFEST_DIR"));
    let rows: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).expect("the fixture")).expect("JSON");
    let found: Vec<(String, Value)> = rows
        .into_iter()
        .filter(|row| {
            let id = row["id"].as_str().unwrap_or("");
            id == test || id.starts_with(&format!("{test}["))
        })
        .map(|row| (row["id"].as_str().unwrap_or("").to_owned(), row["params"].clone()))
        .collect();
    assert!(!found.is_empty(), "no cases for {test}");
    found
}

/// A string parameter; a string with a lone surrogate (no Rust string holds one) as its text
/// with the surrogate left out.
pub fn string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Object(object) if object.contains_key("$surrogates") => {
            let hex = object["$surrogates"].as_str().unwrap_or("");
            let bytes: Vec<u8> =
                (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
            from_surrogate_bytes(&bytes)
        }
        other => panic!("not a string: {other}"),
    }
}

/// JSON as Python's json.dumps writes it: ", " and ": " between items, non-ASCII as \u escapes.
pub fn dumps(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

fn write_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => write_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_json(item, out);
            }
            out.push(']');
        }
        Value::Object(object) => {
            out.push('{');
            for (index, (key, item)) in object.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_string(key, out);
                out.push_str(": ");
                write_json(item, out);
            }
            out.push('}');
        }
    }
}

fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 || (ch as u32) > 0x7f => {
                let mut units = [0u16; 2];
                for unit in ch.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// UTF-8 bytes where surrogates are written one by one (Python's "surrogatepass"): a pair is the
/// character it stands for, a lone surrogate is left out.
fn from_surrogate_bytes(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut index = 0;
    let mut high: Option<u32> = None;
    while index < bytes.len() {
        if bytes[index] == 0xED && index + 2 < bytes.len() && bytes[index + 1] >= 0xA0 {
            let unit = 0xD000 | (u32::from(bytes[index + 1] & 0x3F) << 6) | u32::from(bytes[index + 2] & 0x3F);
            if unit < 0xDC00 {
                high = Some(unit);
            } else if let Some(first) = high.take() {
                out.extend(char::from_u32(0x10000 + ((first - 0xD800) << 10) + (unit - 0xDC00)));
            }
            index += 3;
            continue;
        }
        high = None;
        let width = match bytes[index] {
            byte if byte < 0x80 => 1,
            byte if byte >= 0xF0 => 4,
            byte if byte >= 0xE0 => 3,
            _ => 2,
        };
        out.push_str(&String::from_utf8_lossy(&bytes[index..(index + width).min(bytes.len())]));
        index += width;
    }
    out
}

/// `bare_extraction(html, **kwargs)`: the options the fork's keyword arguments set, its defaults
/// otherwise; the document, or None.
pub fn bare(html: &str, set: impl FnOnce(&mut trafilatura::settings::Options)) -> Option<Document> {
    let mut options =
        trafilatura::settings::Options { format: trafilatura::settings::Format::Python, ..Default::default() };
    set(&mut options);
    trafilatura::bare_extraction(html, &options, &[]).map(|(_, document)| document)
}

/// `extract(html, **kwargs)`: the keyword arguments set on the defaults; the output, or None.
pub fn extract(html: &str, set: impl FnOnce(&mut trafilatura::Args)) -> Option<String> {
    let mut args = trafilatura::Args::default();
    set(&mut args);
    let prune = args.prune_expressions().expect("valid prune expressions");
    trafilatura::extract(html, &args.options(), &prune, args.record_id.as_deref())
}

/// `extract(bytes, **kwargs)`: page bytes (compressed, in any encoding).
pub fn extract_bytes(html: &[u8], set: impl FnOnce(&mut trafilatura::Args)) -> Option<String> {
    let mut args = trafilatura::Args::default();
    set(&mut args);
    let prune = args.prune_expressions().expect("valid prune expressions");
    trafilatura::extract(html, &args.options(), &prune, args.record_id.as_deref())
}

/// The text `bare_extraction` gives.
pub fn bare_text(html: &str, set: impl FnOnce(&mut trafilatura::settings::Options)) -> String {
    bare(html, set).and_then(|document| document.text).unwrap_or_default()
}
