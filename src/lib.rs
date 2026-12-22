//! The main text and metadata of a web page: the felipehertzer/trafilatura fork of trafilatura, in Rust.

pub mod baseline;
pub mod category;
#[cfg(feature = "download")]
pub mod cli;
pub mod config;
pub mod core;
pub mod courlan;
pub mod dateparser;
pub mod decoding;
pub mod deduplication;
#[cfg(feature = "download")]
pub mod downloads;
pub mod dtd;
pub mod external;
#[cfg(feature = "download")]
pub mod feeds;
pub mod htmldate;
pub mod htmlprocessing;
pub mod json_metadata;
pub mod justext;
#[cfg(feature = "langid")]
pub mod langid;
pub mod main_extractor;
pub mod metadata;
pub mod parse;
pub mod pattern;
pub mod readability;
pub mod settings;
#[cfg(feature = "download")]
pub mod sitemaps;
#[cfg(feature = "download")]
pub mod spider;
pub mod tree;
pub mod urls;
pub mod utils;
pub mod xmlout;
pub mod xmlread;
pub mod xpath;
pub mod xpaths;

pub use baseline::{baseline, html2txt};
pub use core::{bare_extraction, extract, extract_with_metadata};
pub use deduplication::reset_caches;
pub use metadata::{MetadataOptions, extract_metadata};
pub use parse::load_html;
pub use settings::{Args, Format, Options};

/// The README's example, run with the documentation tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct Readme;
