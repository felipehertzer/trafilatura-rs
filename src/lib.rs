//! The main text and metadata of a web page: the felipehertzer/trafilatura fork of trafilatura, in Rust.

pub mod baseline;
pub mod core;
pub mod deduplication;
pub mod external;
pub mod htmlprocessing;
pub mod json_metadata;
pub mod justext;
pub mod main_extractor;
pub mod metadata;
pub mod parse;
pub mod pattern;
pub mod readability;
pub mod settings;
pub mod tree;
pub mod urls;
pub mod utils;
pub mod xmlout;
pub mod xpath;
pub mod xpaths;

pub use baseline::{baseline, html2txt};
pub use core::bare_extraction;
pub use metadata::{MetadataOptions, extract_metadata};
pub use parse::load_html;
