//! Helpers shared by the ported test files.
#![allow(dead_code)]

use std::collections::HashSet;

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
