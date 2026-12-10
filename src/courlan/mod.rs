//! The parts of courlan 1.5.0 the fork uses: URL filters, cleaning and checks, link extraction,
//! robots.txt rules and the store of URLs by host.

pub mod clean;
pub mod core;
pub mod filters;
pub mod robots;
pub mod settings;
pub mod store;
pub mod urlutils;

pub use clean::{clean_url, normalize_url, scrub_url};
pub use core::{Check, LinkFilter, check_url, extract_links, filter_links};
pub use filters::{is_navigation_page, is_not_crawlable, lang_filter};
pub use robots::RobotRules;
pub use store::{State, UrlStore};
pub use urlutils::{
    extract_domain, filter_urls, get_base_url, get_host_and_path, get_hostinfo, get_tldinfo, is_external,
};
