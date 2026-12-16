//! The command line: its arguments and their checks, and the processing they ask for (a page on
//! standard input, files of a directory, URLs to download, feeds and sitemaps to search, a website
//! to crawl or probe).
//!
//! What it writes goes through a `Console`: the results and URL lists to standard output, the
//! messages to standard error (warnings and errors by default, more with `-v` and `-vv`). The
//! exit codes: 0 success, 1 some errors, 126 almost all inputs failed, 2 invalid arguments.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, LazyLock, Mutex, mpsc};

use crate::config::Config;
use crate::courlan::{UrlStore, get_base_url};
use crate::downloads::{
    add_to_compressed_dict, buffered_downloads, buffered_response_downloads, filter_blacklist, is_acceptable_length,
    load_download_buffer, pause,
};
use crate::pattern::Pattern;
use crate::settings::{Args, Format, Options};
use crate::spider::{self, CrawlOptions};

/// The version of trafilatura the crate follows.
pub const TRAFILATURA_VERSION: &str = "2.4.0";
/// The output formats of the command line.
pub const SUPPORTED_FMT_CLI: [&str; 7] = ["csv", "json", "html", "markdown", "txt", "xml", "xmltei"];
/// The most files written to one directory: past it, numbered subdirectories.
pub const MAX_FILES_PER_DIRECTORY: usize = 1000;
/// The length of the random file names.
pub const FILENAME_LEN: usize = 8;

/// The default number of threads: the cores, 16 at most.
pub fn parallel_cores() -> usize {
    std::thread::available_parallelism().map_or(1, |cores| cores.get()).min(16)
}

// ---- the console ----

/// How much is written to standard error.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Eq, Ord)]
pub enum Level {
    Debug = 10,
    Info = 20,
    Warning = 30,
    Error = 40,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warning => "WARNING",
            Level::Error => "ERROR",
        }
    }

    /// The level for a number of `-v`: warnings, information, everything.
    pub fn from_verbosity(verbose: u8) -> Level {
        match verbose {
            0 => Level::Warning,
            1 => Level::Info,
            _ => Level::Debug,
        }
    }
}

type Stream<T> = Arc<Mutex<Box<T>>>;

/// Where the command line reads and writes: standard input, output and error, or others.
#[derive(Clone)]
pub struct Console {
    out: Stream<dyn Write + Send>,
    err: Stream<dyn Write + Send>,
    input: Stream<dyn Read + Send>,
    level: Arc<AtomicU8>,
}

impl Console {
    /// The process's standard streams.
    pub fn standard() -> Console {
        Console::with_streams(Box::new(std::io::stdout()), Box::new(std::io::stderr()), Box::new(std::io::stdin()))
    }

    /// Other streams (output, error, input).
    pub fn with_streams(
        out: Box<dyn Write + Send>,
        err: Box<dyn Write + Send>,
        input: Box<dyn Read + Send>,
    ) -> Console {
        Console {
            out: Arc::new(Mutex::new(out)),
            err: Arc::new(Mutex::new(err)),
            input: Arc::new(Mutex::new(input)),
            level: Arc::new(AtomicU8::new(Level::Warning as u8)),
        }
    }

    pub fn set_level(&self, level: Level) {
        self.level.store(level as u8, Ordering::SeqCst);
    }

    pub fn level(&self) -> Level {
        match self.level.load(Ordering::SeqCst) {
            10 => Level::Debug,
            20 => Level::Info,
            40 => Level::Error,
            _ => Level::Warning,
        }
    }

    /// Write to the output as it is.
    pub fn print(&self, text: &str) {
        let mut out = self.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }

    /// Write to the error stream as it is.
    pub fn eprint(&self, text: &str) {
        let mut err = self.err.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = err.write_all(text.as_bytes());
        let _ = err.flush();
    }

    /// A message on the error stream when the level allows it.
    pub fn log(&self, level: Level, message: &str) {
        if level >= self.level() {
            self.eprint(&format!("{}: {message}\n", level.name()));
        }
    }

    pub fn error(&self, message: &str) {
        self.log(Level::Error, message);
    }

    pub fn warning(&self, message: &str) {
        self.log(Level::Warning, message);
    }

    pub fn info(&self, message: &str) {
        self.log(Level::Info, message);
    }

    pub fn debug(&self, message: &str) {
        self.log(Level::Debug, message);
    }

    /// Everything on the input.
    pub fn read_input(&self) -> Vec<u8> {
        let mut data = Vec::new();
        let _ = self.input.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).read_to_end(&mut data);
        data
    }
}

/// A progress bar on the error stream: items done out of the total.
pub struct Progress<'a> {
    console: Option<&'a Console>,
    total: Option<usize>,
    unit: &'static str,
    done: usize,
}

impl<'a> Progress<'a> {
    /// A bar when asked for, else nothing.
    pub fn new(console: &'a Console, shown: bool, total: Option<usize>, unit: &'static str) -> Progress<'a> {
        let bar = Progress { console: shown.then_some(console), total, unit, done: 0 };
        bar.draw();
        bar
    }

    fn draw(&self) {
        if let Some(console) = self.console {
            match self.total {
                Some(total) => console.eprint(&format!("\r{}/{total} {}", self.done, self.unit)),
                None => console.eprint(&format!("\r{} {}", self.done, self.unit)),
            }
        }
    }

    pub fn update(&mut self) {
        self.done += 1;
        self.draw();
    }
}

impl Drop for Progress<'_> {
    fn drop(&mut self) {
        if let Some(console) = self.console {
            console.eprint("\n");
        }
    }
}

// ---- the arguments ----

/// The command-line arguments, after their checks: a navigation URL is in `url`, the blacklist
/// file read into `blacklist` by `process_args`.
#[derive(Clone, Debug, PartialEq)]
pub struct Arguments {
    pub input_file: Option<String>,
    pub input_dir: Option<String>,
    pub url: Option<String>,
    pub parallel: usize,
    pub progress: bool,
    /// The blacklist file.
    pub blacklist_file: Option<String>,
    /// The URLs it holds, once read.
    pub blacklist: Option<HashSet<String>>,
    pub list: bool,
    pub output_dir: Option<String>,
    pub backup_dir: Option<String>,
    pub keep_dirs: bool,
    pub name_from_url: bool,
    pub feed: bool,
    pub sitemap: bool,
    pub crawl: bool,
    pub explore: bool,
    pub probe: bool,
    pub archived: bool,
    pub url_filter: Option<Vec<String>>,
    pub fast: bool,
    pub formatting: Option<bool>,
    pub links: bool,
    /// `--links reference`: numbered links.
    pub link_references: bool,
    pub images: bool,
    pub comments: bool,
    pub tables: bool,
    pub only_with_metadata: bool,
    pub with_metadata: bool,
    pub target_language: Option<String>,
    pub deduplicate: bool,
    pub config_file: Option<String>,
    pub precision: bool,
    pub recall: bool,
    pub output_format: Format,
    pub validate_tei: bool,
    pub verbose: u8,
    /// The files written to a directory before numbered subdirectories are made.
    pub files_per_directory: usize,
}

impl Default for Arguments {
    fn default() -> Self {
        Arguments {
            input_file: None,
            input_dir: None,
            url: None,
            parallel: parallel_cores(),
            progress: false,
            blacklist_file: None,
            blacklist: None,
            list: false,
            output_dir: None,
            backup_dir: None,
            keep_dirs: false,
            name_from_url: false,
            feed: false,
            sitemap: false,
            crawl: false,
            explore: false,
            probe: false,
            archived: false,
            url_filter: None,
            fast: false,
            formatting: None,
            links: false,
            link_references: false,
            images: false,
            comments: true,
            tables: true,
            only_with_metadata: false,
            with_metadata: false,
            target_language: None,
            deduplicate: false,
            config_file: None,
            precision: false,
            recall: false,
            output_format: Format::Txt,
            validate_tei: false,
            verbose: 0,
            files_per_directory: MAX_FILES_PER_DIRECTORY,
        }
    }
}

/// How an option takes its value.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Takes {
    /// None: sets true.
    Flag,
    /// None: sets false.
    NoFlag,
    /// None: counts.
    Count,
    /// One value.
    Value,
    /// One whole number.
    Number,
    /// One value or none (true).
    Optional,
    /// One value or more.
    Values,
    /// One of the formats.
    Choice,
    Help,
    Version,
}

/// An option: its short and long names, its name in the arguments, how it takes its value, its
/// group of options that exclude one another, its help, its value's name.
struct Spec {
    short: Option<&'static str>,
    long: &'static str,
    dest: &'static str,
    takes: Takes,
    exclusive: Option<u8>,
    section: u8,
    help: &'static str,
    metavar: &'static str,
}

const SECTIONS: [(&str, &str); 6] = [
    ("options", ""),
    ("Input", "URLs, files or directories to process"),
    ("Output", "Determines if and how files will be written"),
    ("Navigation", "Link discovery and web crawling"),
    ("Extraction", "Customization of text and metadata processing"),
    ("Format", "Selection of the output format"),
];

#[rustfmt::skip]
const SPECS: &[Spec] = &[
    Spec { short: Some("-h"), long: "--help", dest: "help", takes: Takes::Help, exclusive: None, section: 0, help: "show this help message and exit", metavar: "" },
    Spec { short: Some("-i"), long: "--input-file", dest: "input_file", takes: Takes::Value, exclusive: Some(1), section: 1, help: "name of input file for batch processing", metavar: "INPUT_FILE" },
    Spec { short: None, long: "--input-dir", dest: "input_dir", takes: Takes::Value, exclusive: Some(1), section: 1, help: "read files from a specified directory", metavar: "INPUT_DIR" },
    Spec { short: Some("-u"), long: "--URL", dest: "URL", takes: Takes::Value, exclusive: Some(1), section: 1, help: "custom URL download", metavar: "URL" },
    Spec { short: None, long: "--parallel", dest: "parallel", takes: Takes::Number, exclusive: None, section: 1, help: "specify a number of cores/threads for downloads and/or processing", metavar: "PARALLEL" },
    Spec { short: None, long: "--progress", dest: "progress", takes: Takes::Flag, exclusive: None, section: 1, help: "show a progress bar when processing URL lists or input directories", metavar: "" },
    Spec { short: Some("-b"), long: "--blacklist", dest: "blacklist", takes: Takes::Value, exclusive: None, section: 1, help: "file containing unwanted URLs to discard during processing", metavar: "BLACKLIST" },
    Spec { short: None, long: "--list", dest: "list", takes: Takes::Flag, exclusive: None, section: 2, help: "display a list of URLs without downloading them", metavar: "" },
    Spec { short: Some("-o"), long: "--output-dir", dest: "output_dir", takes: Takes::Value, exclusive: None, section: 2, help: "write results in a specified directory", metavar: "OUTPUT_DIR" },
    Spec { short: None, long: "--backup-dir", dest: "backup_dir", takes: Takes::Value, exclusive: None, section: 2, help: "preserve a copy of downloaded files in a backup directory", metavar: "BACKUP_DIR" },
    Spec { short: None, long: "--keep-dirs", dest: "keep_dirs", takes: Takes::Flag, exclusive: None, section: 2, help: "keep input directory structure and file names", metavar: "" },
    Spec { short: None, long: "--name-from-url", dest: "name_from_url", takes: Takes::Flag, exclusive: None, section: 2, help: "name downloaded output files using their source URLs", metavar: "" },
    Spec { short: None, long: "--feed", dest: "feed", takes: Takes::Optional, exclusive: Some(3), section: 3, help: "look for feeds and/or pass a feed URL as input", metavar: "FEED" },
    Spec { short: None, long: "--sitemap", dest: "sitemap", takes: Takes::Optional, exclusive: Some(3), section: 3, help: "look for sitemaps for the given website and/or enter a sitemap URL", metavar: "SITEMAP" },
    Spec { short: None, long: "--crawl", dest: "crawl", takes: Takes::Optional, exclusive: Some(3), section: 3, help: "crawl a fixed number of pages within a website starting from the given URL", metavar: "CRAWL" },
    Spec { short: None, long: "--explore", dest: "explore", takes: Takes::Optional, exclusive: Some(3), section: 3, help: "explore the given websites (combination of sitemap and crawl)", metavar: "EXPLORE" },
    Spec { short: None, long: "--probe", dest: "probe", takes: Takes::Optional, exclusive: Some(3), section: 3, help: "probe for extractable content (works best with target language)", metavar: "PROBE" },
    Spec { short: None, long: "--archived", dest: "archived", takes: Takes::Flag, exclusive: None, section: 3, help: "try to fetch URLs from the Internet Archive if downloads fail", metavar: "" },
    Spec { short: None, long: "--url-filter", dest: "url_filter", takes: Takes::Values, exclusive: None, section: 3, help: "only process input URLs containing these patterns (space-separated strings)", metavar: "URL_FILTER" },
    Spec { short: Some("-f"), long: "--fast", dest: "fast", takes: Takes::Flag, exclusive: None, section: 4, help: "fast (without fallback detection)", metavar: "" },
    Spec { short: None, long: "--formatting", dest: "formatting", takes: Takes::Flag, exclusive: None, section: 4, help: "include text formatting (bold, italic, etc.)", metavar: "" },
    Spec { short: None, long: "--links", dest: "links", takes: Takes::Optional, exclusive: None, section: 4, help: "include links along with their targets (use 'reference' for numbered links)", metavar: "{reference}" },
    Spec { short: None, long: "--images", dest: "images", takes: Takes::Flag, exclusive: None, section: 4, help: "include image sources in output", metavar: "" },
    Spec { short: None, long: "--no-comments", dest: "comments", takes: Takes::NoFlag, exclusive: None, section: 4, help: "don't output any comments", metavar: "" },
    Spec { short: None, long: "--no-tables", dest: "tables", takes: Takes::NoFlag, exclusive: None, section: 4, help: "don't output any table elements", metavar: "" },
    Spec { short: None, long: "--only-with-metadata", dest: "only_with_metadata", takes: Takes::Flag, exclusive: None, section: 4, help: "only output those documents with title, URL and date", metavar: "" },
    Spec { short: None, long: "--with-metadata", dest: "with_metadata", takes: Takes::Flag, exclusive: None, section: 4, help: "extract and add metadata to the output", metavar: "" },
    Spec { short: None, long: "--target-language", dest: "target_language", takes: Takes::Value, exclusive: None, section: 4, help: "select a target language (ISO 639-1 codes)", metavar: "TARGET_LANGUAGE" },
    Spec { short: None, long: "--deduplicate", dest: "deduplicate", takes: Takes::Flag, exclusive: None, section: 4, help: "filter out duplicate documents and sections", metavar: "" },
    Spec { short: None, long: "--config-file", dest: "config_file", takes: Takes::Value, exclusive: None, section: 4, help: "override standard extraction parameters with a custom config file", metavar: "CONFIG_FILE" },
    Spec { short: None, long: "--precision", dest: "precision", takes: Takes::Flag, exclusive: None, section: 4, help: "favor extraction precision (less noise, possibly less text)", metavar: "" },
    Spec { short: None, long: "--recall", dest: "recall", takes: Takes::Flag, exclusive: None, section: 4, help: "favor extraction recall (more text, possibly more noise)", metavar: "" },
    Spec { short: None, long: "--output-format", dest: "output_format", takes: Takes::Choice, exclusive: Some(5), section: 5, help: "determine output format", metavar: "{csv,json,html,markdown,txt,xml,xmltei}" },
    Spec { short: None, long: "--csv", dest: "csv", takes: Takes::Flag, exclusive: Some(5), section: 5, help: "shorthand for CSV output", metavar: "" },
    Spec { short: None, long: "--html", dest: "html", takes: Takes::Flag, exclusive: Some(5), section: 5, help: "shorthand for HTML output", metavar: "" },
    Spec { short: None, long: "--json", dest: "json", takes: Takes::Flag, exclusive: Some(5), section: 5, help: "shorthand for JSON output", metavar: "" },
    Spec { short: None, long: "--markdown", dest: "markdown", takes: Takes::Flag, exclusive: Some(5), section: 5, help: "shorthand for MD output", metavar: "" },
    Spec { short: None, long: "--xml", dest: "xml", takes: Takes::Flag, exclusive: Some(5), section: 5, help: "shorthand for XML output", metavar: "" },
    Spec { short: None, long: "--xmltei", dest: "xmltei", takes: Takes::Flag, exclusive: Some(5), section: 5, help: "shorthand for XML TEI output", metavar: "" },
    Spec { short: None, long: "--validate-tei", dest: "validate_tei", takes: Takes::Flag, exclusive: None, section: 5, help: "validate XML TEI output", metavar: "" },
    Spec { short: Some("-v"), long: "--verbose", dest: "verbose", takes: Takes::Count, exclusive: None, section: 0, help: "increase logging verbosity (-v or -vv)", metavar: "" },
    Spec { short: None, long: "--version", dest: "version", takes: Takes::Version, exclusive: None, section: 0, help: "show version information and exit", metavar: "" },
];

/// The navigation options, which take a URL as optional value.
const NAVIGATION_OPTS: [&str; 5] = ["feed", "sitemap", "crawl", "explore", "probe"];

/// The options `--list` neither downloads nor extracts with, hence ignores.
const LIST_IGNORED_OPTS: [&str; 18] = [
    "fast",
    "formatting",
    "precision",
    "recall",
    "images",
    "links",
    "with_metadata",
    "only_with_metadata",
    "comments",
    "tables",
    "deduplicate",
    "output_format",
    "output_dir",
    "validate_tei",
    "archived",
    "backup_dir",
    "name_from_url",
    "progress",
];

fn names(spec: &Spec) -> String {
    match spec.short {
        Some(short) => format!("{short}/{}", spec.long),
        None => spec.long.to_owned(),
    }
}

/// The usage line.
fn usage() -> String {
    let mut usage = String::from("usage: trafilatura");
    let mut group: Option<u8> = None;
    for spec in SPECS {
        let name = spec.short.unwrap_or(spec.long);
        let part = match spec.takes {
            Takes::Value | Takes::Number | Takes::Choice => format!("{name} {}", spec.metavar),
            Takes::Optional => format!("{name} [{}]", spec.metavar),
            Takes::Values => format!("{name} {} [{} ...]", spec.metavar, spec.metavar),
            _ => name.to_owned(),
        };
        match (spec.exclusive, group) {
            (Some(current), Some(open)) if current == open => {
                let _ = write!(usage, " | {part}");
            }
            (Some(current), _) => {
                if group.is_some() {
                    usage.push(']');
                }
                let _ = write!(usage, " [{part}");
                group = Some(current);
            }
            (None, _) => {
                if group.take().is_some() {
                    usage.push(']');
                }
                let _ = write!(usage, " [{part}]");
            }
        }
    }
    if group.is_some() {
        usage.push(']');
    }
    usage
}

/// The help text.
fn help() -> String {
    let mut text = format!("{}\n\nCommand-line interface for Trafilatura\n", usage());
    for (section, (title, description)) in SECTIONS.iter().enumerate() {
        let _ = write!(text, "\n{title}:\n");
        if !description.is_empty() {
            let _ = write!(text, "  {description}\n\n");
        }
        for spec in SPECS.iter().filter(|spec| spec.section as usize == section) {
            let value = match spec.takes {
                Takes::Value | Takes::Number | Takes::Choice => format!(" {}", spec.metavar),
                Takes::Optional => format!(" [{}]", spec.metavar),
                Takes::Values => format!(" {} [{} ...]", spec.metavar, spec.metavar),
                _ => String::new(),
            };
            let label = match spec.short {
                Some(short) => format!("{short}{value}, {}{value}", spec.long),
                None => format!("{}{value}", spec.long),
            };
            if label.len() <= 22 {
                let _ = writeln!(text, "  {label:<22}  {}", spec.help);
            } else {
                let _ = writeln!(text, "  {label}\n                          {}", spec.help);
            }
        }
    }
    text
}

fn version() -> String {
    format!("Trafilatura {TRAFILATURA_VERSION} - Rust {}\n", env!("TRAFILATURA_RUSTC_VERSION"))
}

/// Stop with the usage and an error on the error stream: the arguments are not valid.
fn fail(console: &Console, message: &str) -> i32 {
    console.eprint(&format!("{}\ntrafilatura: error: {message}\n", usage()));
    2
}

/// Whether a token is a value rather than an option: not starting with `-`, `-` alone, a negative
/// number, or holding a space.
fn is_value(token: &str) -> bool {
    !token.starts_with('-') || token == "-" || token.contains(' ') || NEGATIVE_NUMBER.is_match(token)
}

static NEGATIVE_NUMBER: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"^-\d+$|^-\d*\.\d+$"));

/// The option a long name stands for: written in full, or the beginning of one alone.
fn find_long(name: &str) -> Result<&'static Spec, String> {
    if let Some(spec) = SPECS.iter().find(|spec| spec.long == name) {
        return Ok(spec);
    }
    let matching: Vec<&Spec> = SPECS.iter().filter(|spec| spec.long.starts_with(name)).collect();
    match matching.as_slice() {
        [spec] => Ok(spec),
        [] => Err(format!("unrecognized arguments: {name}")),
        several => Err(format!(
            "ambiguous option: {name} could match {}",
            several.iter().map(|spec| spec.long).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// A value as parsed: a flag, a count, one value or several.
#[derive(Clone, Debug)]
enum Given {
    Set(bool),
    Count(u8),
    Text(String),
    Texts(Vec<String>),
}

/// Parse and check the arguments; on failure, or for `--help` and `--version`, the exit code (the
/// help, version or error written).
pub fn parse_args(argv: &[String], console: &Console) -> Result<Arguments, i32> {
    let mut given: Vec<(&'static Spec, Given)> = Vec::new();
    let mut rest: Vec<String> = Vec::new();
    let mut tokens = argv.iter().peekable();
    let mut only_values = false;
    while let Some(token) = tokens.next() {
        if only_values || is_value(token) {
            rest.push(token.clone());
            continue;
        }
        if token == "--" {
            only_values = true;
            continue;
        }
        // the option and a value written with it
        let mut found: Vec<(&'static Spec, Option<String>)> = Vec::new();
        if token.starts_with("--") {
            let (name, attached) = match token.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (token.as_str(), None),
            };
            match find_long(name) {
                Ok(spec) => found.push((spec, attached)),
                Err(message) => return Err(fail(console, &message)),
            }
        } else {
            // short options together: -vv, -uURL
            for (at, letter) in token[1..].char_indices() {
                let short = format!("-{letter}");
                let Some(spec) = SPECS.iter().find(|spec| spec.short == Some(short.as_str())) else {
                    return Err(fail(console, &format!("unrecognized arguments: {token}")));
                };
                let after = &token[1 + at + letter.len_utf8()..];
                if matches!(spec.takes, Takes::Flag | Takes::NoFlag | Takes::Count | Takes::Help | Takes::Version) {
                    found.push((spec, None));
                    continue;
                }
                found.push((spec, (!after.is_empty()).then(|| after.trim_start_matches('=').to_owned())));
                break;
            }
        }
        for (spec, attached) in found {
            let value = match spec.takes {
                Takes::Help => {
                    console.print(&help());
                    return Err(0);
                }
                Takes::Version => {
                    console.print(&version());
                    return Err(0);
                }
                Takes::Flag | Takes::NoFlag => {
                    if attached.is_some() {
                        return Err(fail(
                            console,
                            &format!(
                                "argument {}: ignored explicit argument '{}'",
                                names(spec),
                                attached.unwrap_or_default()
                            ),
                        ));
                    }
                    Given::Set(spec.takes == Takes::Flag)
                }
                Takes::Count => {
                    let count = given.iter().rev().find(|(known, _)| known.dest == spec.dest).map_or(
                        0,
                        |(_, value)| match value {
                            Given::Count(count) => *count,
                            _ => 0,
                        },
                    );
                    Given::Count(count.saturating_add(1))
                }
                Takes::Value | Takes::Number | Takes::Choice => {
                    let value = match attached {
                        Some(value) => value,
                        None => match tokens.next_if(|next| is_value(next)) {
                            Some(next) => next.clone(),
                            None => {
                                return Err(fail(console, &format!("argument {}: expected one argument", names(spec))));
                            }
                        },
                    };
                    if spec.takes == Takes::Number && value.trim().parse::<i64>().is_err() {
                        return Err(fail(console, &format!("argument {}: invalid int value: '{value}'", names(spec))));
                    }
                    if spec.takes == Takes::Choice && !SUPPORTED_FMT_CLI.contains(&value.as_str()) {
                        let choices =
                            SUPPORTED_FMT_CLI.iter().map(|name| format!("'{name}'")).collect::<Vec<_>>().join(", ");
                        return Err(fail(
                            console,
                            &format!("argument {}: invalid choice: '{value}' (choose from {choices})", names(spec)),
                        ));
                    }
                    Given::Text(value)
                }
                Takes::Optional => match attached.or_else(|| tokens.next_if(|next| is_value(next)).cloned()) {
                    // --links takes 'reference' only
                    Some(value) if spec.dest == "links" && value != "reference" => {
                        return Err(fail(
                            console,
                            &format!("argument {}: invalid choice: '{value}' (choose from 'reference')", names(spec)),
                        ));
                    }
                    Some(value) => Given::Text(value),
                    None => Given::Set(true),
                },
                Takes::Values => {
                    let mut values: Vec<String> = attached.into_iter().collect();
                    while let Some(next) = tokens.next_if(|next| is_value(next)) {
                        values.push(next.clone());
                    }
                    if values.is_empty() {
                        return Err(fail(
                            console,
                            &format!("argument {}: expected at least one argument", names(spec)),
                        ));
                    }
                    Given::Texts(values)
                }
            };
            // options of one group exclude one another
            if let Some(group) = spec.exclusive
                && let Some((other, _)) =
                    given.iter().find(|(known, _)| known.exclusive == Some(group) && known.dest != spec.dest)
            {
                return Err(fail(
                    console,
                    &format!("argument {}: not allowed with argument {}", names(spec), names(other)),
                ));
            }
            given.push((spec, value));
        }
    }
    if !rest.is_empty() {
        return Err(fail(console, &format!("unrecognized arguments: {}", rest.join(" "))));
    }
    let (mut args, navigation_values) = arguments_from(&given);
    validate_args(&mut args, &given, navigation_values, console)?;
    Ok(args)
}

/// The arguments from what was given, the navigation options with their values apart.
fn arguments_from(given: &[(&'static Spec, Given)]) -> (Arguments, Vec<(&'static str, Option<String>)>) {
    let mut args = Arguments::default();
    let mut navigation: Vec<(&'static str, Option<String>)> = Vec::new();
    for (spec, value) in given {
        let text = || match value {
            Given::Text(text) => Some(text.clone()),
            _ => None,
        };
        let flag = matches!(value, Given::Set(true));
        match spec.dest {
            "input_file" => args.input_file = text(),
            "input_dir" => args.input_dir = text(),
            "URL" => args.url = text(),
            "parallel" => {
                args.parallel =
                    text().and_then(|text| text.trim().parse::<i64>().ok()).map_or(0, |number| number.max(0) as usize)
            }
            "progress" => args.progress = flag,
            "blacklist" => args.blacklist_file = text(),
            "list" => args.list = flag,
            "output_dir" => args.output_dir = text(),
            "backup_dir" => args.backup_dir = text(),
            "keep_dirs" => args.keep_dirs = flag,
            "name_from_url" => args.name_from_url = flag,
            "feed" | "sitemap" | "crawl" | "explore" | "probe" => {
                navigation.retain(|(dest, _)| dest != &spec.dest);
                navigation.push((spec.dest, text()));
            }
            "archived" => args.archived = flag,
            "url_filter" => {
                if let Given::Texts(values) = value {
                    args.url_filter = Some(values.clone());
                }
            }
            "fast" => args.fast = flag,
            "formatting" => args.formatting = Some(true),
            "links" => {
                args.links = true;
                args.link_references = matches!(value, Given::Text(_));
            }
            "images" => args.images = flag,
            "comments" => args.comments = false,
            "tables" => args.tables = false,
            "only_with_metadata" => args.only_with_metadata = flag,
            "with_metadata" => args.with_metadata = flag,
            "target_language" => args.target_language = text(),
            "deduplicate" => args.deduplicate = flag,
            "config_file" => args.config_file = text(),
            "precision" => args.precision = flag,
            "recall" => args.recall = flag,
            "output_format" => args.output_format = text().and_then(|name| Format::parse(&name)).unwrap_or(Format::Txt),
            "validate_tei" => args.validate_tei = flag,
            "verbose" => {
                if let Given::Count(count) = value {
                    args.verbose = *count;
                }
            }
            _ => {}
        }
    }
    // the format shorthands
    for (dest, format) in [
        ("csv", Format::Csv),
        ("html", Format::Html),
        ("json", Format::Json),
        ("markdown", Format::Markdown),
        ("xml", Format::Xml),
        ("xmltei", Format::XmlTei),
    ] {
        if given.iter().any(|(spec, _)| spec.dest == dest) {
            args.output_format = format;
            break;
        }
    }
    for (dest, _) in &navigation {
        match *dest {
            "feed" => args.feed = true,
            "sitemap" => args.sitemap = true,
            "crawl" => args.crawl = true,
            "explore" => args.explore = true,
            _ => args.probe = true,
        }
    }
    (args, navigation)
}

/// The keys the extraction and the downloads read, with the kind of value each takes.
const TYPED_SETTINGS: [(&str, &str); 16] = [
    ("MIN_EXTRACTED_SIZE", "int"),
    ("MIN_OUTPUT_SIZE", "int"),
    ("MIN_OUTPUT_COMM_SIZE", "int"),
    ("MIN_DUPLCHECK_SIZE", "int"),
    ("MAX_REPETITIONS", "int"),
    ("MAX_FILE_SIZE", "int"),
    ("MIN_FILE_SIZE", "int"),
    ("EXTENSIVE_DATE_SEARCH", "bool"),
    ("SLEEP_TIME", "float"),
    ("DOWNLOAD_TIMEOUT", "int"),
    ("MAX_REDIRECTS", "int"),
    ("SSRF_PROTECTION", "bool"),
    ("INSECURE_SSL_FALLBACK", "bool"),
    ("EXTERNAL_URLS", "bool"),
    ("MIN_EXTRACTED_COMM_SIZE", "int"),
    ("MAX_TREE_SIZE", "optional"),
];

/// A settings file that can be read, with values of the right kind.
pub fn check_config_file(path: &str) -> Result<Config, String> {
    let bytes = std::fs::read(path).map_err(|error| os_message(&error))?;
    let text = String::from_utf8(bytes).map_err(|_| "not UTF-8 text".to_owned())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    Config::check(text)?;
    let mut config = Config::default();
    config.read(text);
    for (key, kind) in TYPED_SETTINGS {
        let Some(value) = config.get(key) else { continue };
        let fits = match kind {
            "int" => config.get_int(key).is_some(),
            "float" => config.get_float(key).is_some(),
            "bool" => config.get_bool(key).is_some(),
            _ => true,
        };
        if !fits {
            let expected = match kind {
                "int" => "a whole number",
                "float" => "a number",
                _ => "1, yes, true, on, 0, no, false or off",
            };
            return Err(format!("{key} = {value}: not {expected}"));
        }
    }
    Ok(config)
}

/// An I/O error as the system words it, without the error number.
fn os_message(error: &std::io::Error) -> String {
    let message = error.to_string();
    match message.find(" (os error") {
        Some(at) => message[..at].to_owned(),
        None => message,
    }
}

/// The checks across options: a navigation URL moved to `url`, readable input files, a settings
/// file that holds, the options that need others.
fn validate_args(
    args: &mut Arguments,
    given: &[(&'static Spec, Given)],
    navigation_values: Vec<(&'static str, Option<String>)>,
    console: &Console,
) -> Result<(), i32> {
    let navigation =
        NAVIGATION_OPTS.iter().find_map(|option| navigation_values.iter().find(|(dest, _)| dest == option)).cloned();
    if let Some((option, value)) = &navigation {
        if args.input_dir.is_some() {
            return Err(fail(console, &format!("--{option} cannot be combined with --input-dir")));
        }
        if let Some(value) = value {
            if !value.is_empty() && (args.url.is_some() || args.input_file.is_some()) {
                return Err(fail(
                    console,
                    &format!("--{option}: give the URL once, as its value or with -u/--URL or -i/--input-file"),
                ));
            }
            if args.url.is_none() && !value.is_empty() {
                args.url = Some(value.clone());
            }
        }
        if args.url.is_none() && args.input_file.is_none() {
            return Err(fail(
                console,
                &format!("--{option} requires a URL, as its value or with -u/--URL or -i/--input-file"),
            ));
        }
    }
    // pipes are valid lists, the settings file is read several times
    for (option, filename, regular) in [
        ("-i/--input-file", &args.input_file, false),
        ("-b/--blacklist", &args.blacklist_file, false),
        ("--config-file", &args.config_file, true),
    ] {
        let Some(filename) = filename else { continue };
        let metadata = match std::fs::metadata(filename) {
            Ok(metadata) => metadata,
            Err(error) => return Err(fail(console, &format!("{option}: {}: {filename}", os_message(&error)))),
        };
        if metadata.is_dir() || (regular && !metadata.is_file()) {
            return Err(fail(console, &format!("{option}: not a file: {filename}")));
        }
        if metadata.is_file() && std::fs::File::open(filename).is_err() {
            return Err(fail(console, &format!("{option}: cannot read {filename}")));
        }
    }
    // a settings file that cannot be read would stop the run halfway
    if let Some(filename) = &args.config_file
        && let Err(message) = check_config_file(filename)
    {
        return Err(fail(console, &format!("--config-file: {message}")));
    }
    if args.parallel < 1 {
        return Err(fail(console, "--parallel must be a positive integer"));
    }
    if args.name_from_url {
        if args.output_dir.is_none() {
            return Err(fail(console, "--name-from-url requires an output directory (-o/--output-dir)"));
        }
        if args.crawl || args.probe || (args.url.is_none() && args.input_file.is_none()) {
            return Err(fail(
                console,
                "--name-from-url requires -u/--URL or -i/--input-file and cannot be combined with --crawl or --probe",
            ));
        }
    }
    if args.keep_dirs && !(args.input_dir.is_some() && args.output_dir.is_some()) {
        return Err(fail(
            console,
            "--keep-dirs requires --input-dir and -o/--output-dir, use --name-from-url to name files after URLs",
        ));
    }
    if args.list {
        if args.input_dir.is_some() {
            console.eprint("--list has no effect on --input-dir, the files are processed\n");
        } else {
            let mut ignored: Vec<&str> = SPECS
                .iter()
                .filter(|spec| {
                    let ignorable = LIST_IGNORED_OPTS.contains(&spec.dest)
                        || (spec.dest == "target_language" && navigation.is_none());
                    ignorable && differs_from_default(spec.dest, args, given)
                })
                .map(|spec| spec.long)
                .collect();
            ignored.sort_unstable();
            if !ignored.is_empty() {
                console
                    .eprint(&format!("--list only prints URLs; these options are ignored: {}\n", ignored.join(", ")));
            }
        }
    }
    Ok(())
}

/// Whether an option's value is not its default.
fn differs_from_default(dest: &str, args: &Arguments, given: &[(&'static Spec, Given)]) -> bool {
    let default = Arguments::default();
    match dest {
        "output_format" => args.output_format != default.output_format,
        "comments" => !args.comments,
        "tables" => !args.tables,
        "formatting" => args.formatting.is_some(),
        "output_dir" => args.output_dir.is_some(),
        "backup_dir" => args.backup_dir.is_some(),
        "target_language" => args.target_language.is_some(),
        _ => given.iter().any(|(spec, value)| spec.dest == dest && matches!(value, Given::Set(true))),
    }
}

/// The extraction options the arguments make.
pub fn args_to_extractor(args: &Arguments) -> Options {
    let config = args.config_file.as_ref().and_then(|path| check_config_file(path).ok()).unwrap_or_default();
    Args {
        config: Some(config),
        output_format: args.output_format,
        fast: args.fast,
        include_formatting: args.formatting,
        favor_precision: args.precision,
        favor_recall: args.recall,
        include_comments: args.comments,
        include_tables: args.tables,
        include_images: args.images,
        include_links: args.links,
        link_references: args.link_references,
        deduplicate: args.deduplicate,
        target_language: args.target_language.clone(),
        with_metadata: args.with_metadata,
        only_with_metadata: args.only_with_metadata,
        tei_validation: args.validate_tei,
        ..Args::default()
    }
    .options()
}

// ---- input ----

/// Lines as a text file reads them: ended by `\n`, `\r\n` or `\r`.
fn file_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'\n' => {
                lines.push(&text[start..at]);
                start = at + 1;
            }
            b'\r' => {
                lines.push(&text[start..at]);
                if bytes.get(at + 1) == Some(&b'\n') {
                    at += 1;
                }
                start = at + 1;
            }
            _ => {}
        }
        at += 1;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// A text file as UTF-8 (a byte order mark left out); None when it is not UTF-8.
fn read_utf8(path: &str) -> std::io::Result<Option<String>> {
    let bytes = std::fs::read(path)?;
    Ok(String::from_utf8(bytes).ok().map(|text| text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text)))
}

/// The URLs to process, each once in input order: the input file's (the first token of each line,
/// the rest a comment) or the URL given. An error for an input file not in UTF-8.
pub fn load_input_urls(args: &Arguments, console: &Console) -> Result<Vec<String>, String> {
    let mut input_urls: Vec<String> = Vec::new();
    if let Some(input_file) = &args.input_file {
        let text = match read_utf8(input_file) {
            Ok(Some(text)) => text,
            Ok(None) => return Err("ERROR: system, file type or buffer encoding".to_owned()),
            Err(error) => return Err(format!("ERROR: {}: {input_file}", os_message(&error))),
        };
        for line in file_lines(&text) {
            let line = line.trim_matches(crate::utils::py_isspace).replace('\t', " ");
            let url = line.split(' ').next().unwrap_or("");
            if !url.is_empty() {
                input_urls.push(url.to_owned());
            }
        }
    } else if let Some(url) = &args.url {
        input_urls.push(url.clone());
    }
    if input_urls.is_empty() {
        console.warning("No input provided");
    }
    let mut seen = HashSet::new();
    Ok(input_urls.into_iter().filter(|url| seen.insert(url.clone())).collect())
}

/// The unwanted URLs of a file, one per line.
pub fn load_blacklist(filename: &str) -> std::io::Result<HashSet<String>> {
    let text =
        read_utf8(filename)?.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "not UTF-8 text"))?;
    Ok(file_lines(&text).into_iter().map(|line| line.trim_matches(crate::utils::py_isspace).to_owned()).collect())
}

/// The input URLs in a store by host, after the blacklist and the URL filter.
pub fn load_input_dict(args: &Arguments, console: &Console) -> Result<UrlStore, String> {
    let inputlist = load_input_urls(args, console)?;
    let store = add_to_compressed_dict(
        &inputlist,
        args.blacklist.as_ref(),
        args.url_filter.as_deref(),
        None,
        args.sitemap && !args.list,
    );
    if !inputlist.is_empty() && store.total_url_number() == 0 {
        console.warning("No input URL left after validation, blacklist and URL filter");
    }
    Ok(store)
}

// ---- output ----

/// Whether the directory exists or can be made.
pub fn check_outputdir_status(directory: &str, console: &Console) -> bool {
    if std::fs::create_dir_all(directory).is_err() {
        console.eprint(&format!("ERROR: Destination directory cannot be created: {directory}\n"));
        return false;
    }
    true
}

/// The directory for the file number `counter` (none: the directory itself), `per_directory`
/// files in each.
pub fn determine_counter_dir(dirname: &str, counter: i64, per_directory: usize) -> String {
    if counter < 0 {
        return dirname.to_owned();
    }
    join_path(dirname, &(counter as usize / per_directory.max(1) + 1).to_string())
}

/// Two paths joined as `os.path.join` joins them: an absolute second one replaces the first.
fn join_path(first: &str, second: &str) -> String {
    if second.starts_with('/') || first.is_empty() {
        return second.to_owned();
    }
    if first.ends_with('/') { format!("{first}{second}") } else { format!("{first}/{second}") }
}

const CHAR_CLASS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// The random generator of the file names: seeded alike in each run, so the names are the same
/// from one run to the next.
static FILENAME_RANDOM: LazyLock<Mutex<u64>> = LazyLock::new(|| Mutex::new(345));

fn random_filename() -> String {
    let mut state = FILENAME_RANDOM.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    (0..FILENAME_LEN)
        .map(|_| {
            // splitmix64
            *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = *state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            CHAR_CLASS[(z % CHAR_CLASS.len() as u64) as usize] as char
        })
        .collect()
}

/// A path in the directory not taken yet, with a random name, and the name.
pub fn get_writable_path(destdir: &str, extension: &str) -> (String, String) {
    get_writable_path_with(destdir, extension, random_filename)
}

/// `get_writable_path` with the names drawn from `names`.
pub fn get_writable_path_with(destdir: &str, extension: &str, mut names: impl FnMut() -> String) -> (String, String) {
    loop {
        let filename = names();
        let output_path = join_path(destdir, &format!("{filename}{extension}"));
        if std::fs::symlink_metadata(&output_path).is_err() {
            return (output_path, filename);
        }
    }
}

static STRIP_EXTENSION: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\.[a-z]{2,5}$"));
static UNSAFE_CHARACTERS: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[^A-Za-z0-9_.-]+"));

/// A file name from a hash of the content's words (markup left out), base64 for URLs.
pub fn generate_hash_filename(content: &str) -> String {
    crate::deduplication::hash_filename(content)
}

/// A readable file name from a URL (host and path, characters other than ASCII letters, digits,
/// `.`, `_` and `-` replaced, 120 at most) and a hash of the whole URL telling URLs apart.
pub fn generate_url_filename(url: &str) -> String {
    use blake2::Blake2b;
    use blake2::digest::Digest;
    use blake2::digest::consts::U8;
    let parts = crate::urls::split(url).unwrap_or_default();
    let host = parts.hostname().unwrap_or_else(|| "None".to_owned());
    let path = String::from_utf8_lossy(&crate::urls::percent_decode(&parts.path)).into_owned();
    let readable = UNSAFE_CHARACTERS.replace_all(&format!("{host}{path}"), "_").into_owned();
    let prefix: String = readable.chars().take(120).collect::<String>().trim_matches(['.', '_', '-']).to_owned();
    let hex: String = Blake2b::<U8>::digest(url.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}-{hex}")
}

/// A path made absolute and without `.` and `..`, without looking at the file system.
fn absolute_lexical(path: &Path) -> PathBuf {
    let joined =
        if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(path) };
    let mut normal = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                normal.pop();
            }
            Component::CurDir => {}
            other => normal.push(other.as_os_str()),
        }
    }
    normal
}

/// A path relative to a directory, as `os.path.relpath` makes it.
fn relative_path(path: &str, start: &str) -> PathBuf {
    let (path, start) = (absolute_lexical(Path::new(path)), absolute_lexical(Path::new(start)));
    let (path_parts, start_parts): (Vec<Component>, Vec<Component>) =
        (path.components().collect(), start.components().collect());
    let common = path_parts.iter().zip(&start_parts).take_while(|(a, b)| a == b).count();
    let mut relative = PathBuf::new();
    for _ in common..start_parts.len() {
        relative.push("..");
    }
    for part in &path_parts[common..] {
        relative.push(part.as_os_str());
    }
    relative
}

/// The output file and its directory: under the output directory, with the input file's place and
/// name (`--keep-dirs`, the extension replaced), else a numbered subdirectory when there are many
/// files and a name from the URL or a hash of the content.
pub fn determine_output_path(
    args: &Arguments,
    orig_filename: &str,
    content: &str,
    counter: i64,
    new_filename: Option<&str>,
) -> (String, String) {
    let extension = match args.output_format {
        Format::Csv => ".csv",
        Format::Html => ".html",
        Format::Json => ".json",
        Format::Xml | Format::XmlTei => ".xml",
        _ => ".txt",
    };
    let output_dir = args.output_dir.as_deref().unwrap_or("");
    let (destination_dir, filename) = if args.keep_dirs {
        let relative = relative_path(orig_filename, args.input_dir.as_deref().unwrap_or("."));
        let parent = relative.parent().filter(|parent| !parent.as_os_str().is_empty());
        let destination = match parent {
            Some(parent) => Path::new(output_dir).join(parent).to_string_lossy().into_owned(),
            None => Path::new(output_dir).to_string_lossy().into_owned(),
        };
        let name = relative.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        (destination, STRIP_EXTENSION.replace_all(&name, "").into_owned())
    } else {
        let name =
            new_filename.filter(|name| !name.is_empty()).map_or_else(|| generate_hash_filename(content), str::to_owned);
        (determine_counter_dir(output_dir, counter, args.files_per_directory), name)
    };
    (join_path(&destination_dir, &format!("{filename}{extension}")), destination_dir)
}

fn write_gzip(path: &str, data: &[u8]) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    encoder.write_all(data)?;
    encoder.finish()?;
    Ok(())
}

/// Keep a gzipped copy of the page in the backup directory; the file name (without extension).
pub fn archive_html(
    htmlstring: &str,
    args: &Arguments,
    counter: i64,
    new_filename: Option<&str>,
    console: &Console,
) -> String {
    let destination =
        determine_counter_dir(args.backup_dir.as_deref().unwrap_or(""), counter, args.files_per_directory);
    let (output_path, filename) = match new_filename.filter(|name| !name.is_empty()) {
        Some(name) => (join_path(&destination, &format!("{name}.html.gz")), name.to_owned()),
        None => get_writable_path(&destination, ".html.gz"),
    };
    if check_outputdir_status(&destination, console)
        && let Err(error) = write_gzip(&output_path, htmlstring.as_bytes())
    {
        console.error(&format!("Cannot write {output_path}: {error}"));
    }
    filename
}

/// A path through its symbolic links (its parts that exist), to compare destinations with inputs.
fn absolute_path(path: &str) -> PathBuf {
    let lexical = absolute_lexical(Path::new(path));
    let mut existing = lexical.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(resolved) = existing.canonicalize() {
            let mut full = resolved;
            for part in tail.iter().rev() {
                full.push(part);
            }
            return full;
        }
        match (existing.file_name().map(ToOwned::to_owned), existing.parent().map(Path::to_path_buf)) {
            (Some(name), Some(parent)) => {
                tail.push(name);
                existing = parent;
            }
            _ => return lexical,
        }
    }
}

/// Write a result: to the output (a line each, CSV rows as they are) or to a file of the output
/// directory, never over the input file.
pub fn write_result(
    result: Option<&str>,
    args: &Arguments,
    orig_filename: &str,
    counter: i64,
    new_filename: Option<&str>,
    console: &Console,
) {
    let Some(result) = result else { return };
    let Some(_) = &args.output_dir else {
        if args.output_format == Format::Csv {
            console.print(result);
        } else {
            console.print(&format!("{result}\n"));
        }
        return;
    };
    let (destination_path, destination_dir) = determine_output_path(args, orig_filename, result, counter, new_filename);
    if !orig_filename.is_empty() && absolute_path(&destination_path) == absolute_path(orig_filename) {
        console.error(&format!("Skipping {orig_filename}: the output path would overwrite the input file"));
        return;
    }
    if check_outputdir_status(&destination_dir, console)
        && let Err(error) = std::fs::write(&destination_path, result)
    {
        console.error(&format!("Cannot write {destination_path}: {error}"));
    }
}

/// The files of a directory and its subdirectories (symbolic links to directories not followed),
/// the directories to exclude left out; each directory that cannot be read handed to `onerror`.
pub fn generate_filelist(
    inputdir: &str,
    exclude_dirs: &[Option<&str>],
    onerror: &mut dyn FnMut(String),
) -> Vec<String> {
    let excluded: HashSet<PathBuf> = exclude_dirs.iter().flatten().map(|path| absolute_path(path)).collect();
    let mut files = Vec::new();
    let mut pending = vec![inputdir.to_owned()];
    while let Some(directory) = pending.pop() {
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) => {
                onerror(format!("{directory}: {}", os_message(&error)));
                continue;
            }
        };
        let mut subdirectories = Vec::new();
        let mut names: Vec<(String, bool)> = Vec::new();
        for entry in entries.flatten() {
            let path = join_path(&directory, &entry.file_name().to_string_lossy());
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            let links_to_dir = !is_dir
                && entry.file_type().is_ok_and(|kind| kind.is_symlink())
                && std::fs::metadata(&path).is_ok_and(|meta| meta.is_dir());
            names.push((path, is_dir || links_to_dir));
            if is_dir {
                subdirectories.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        names.sort();
        for (path, directory_like) in names {
            if !directory_like {
                files.push(path);
            }
        }
        subdirectories.sort();
        for name in subdirectories.into_iter().rev() {
            let path = join_path(&directory, &name);
            if excluded.is_empty() || !excluded.contains(&absolute_path(&path)) {
                pending.push(path);
            }
        }
    }
    files
}

// ---- processing ----

/// A page to extract from: bytes read, or text downloaded (its length counted in characters).
#[derive(Clone, Copy, Debug)]
pub enum Page<'a> {
    Bytes(&'a [u8]),
    Text(&'a str),
}

impl Page<'_> {
    fn len(&self) -> usize {
        match self {
            Page::Bytes(bytes) => bytes.len(),
            Page::Text(text) => text.chars().count(),
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Page::Bytes(bytes) => bytes,
            Page::Text(text) => text.as_bytes(),
        }
    }
}

/// The extraction with its safeguards: an empty document or one of the wrong size is reported,
/// a failure of the extraction too, and the run goes on.
pub fn examine(
    page: Option<Page<'_>>,
    args: &Arguments,
    options: Option<&Options>,
    url: Option<&str>,
    console: &Console,
) -> Option<String> {
    let made;
    let options = match options {
        Some(options) => options,
        None => {
            made = args_to_extractor(args);
            &made
        }
    };
    let Some(page) = page else {
        console.eprint("ERROR: empty document\n");
        return None;
    };
    if !is_acceptable_length(page.len(), options, url) {
        if let Some(url) = url {
            console.error(&format!("too small/incorrect for URL {url}"));
        }
        console.eprint("ERROR: file size\n");
        return None;
    }
    let options = match url {
        Some(url) => options.for_url(url),
        None => options.clone(),
    };
    let bytes = page.bytes();
    guarded(console, || crate::core::extract(bytes, &options, &[], None))
}

/// An extraction whose failure (a panic) is reported on the error stream instead of ending the run.
fn guarded(console: &Console, extraction: impl FnOnce() -> Option<String>) -> Option<String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(extraction)) {
        Ok(result) => result,
        Err(panic) => {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()));
            console.eprint(&format!("ERROR: {}\n", message.unwrap_or_else(|| "extraction failed".to_owned())));
            None
        }
    }
}

/// Extract from a file of the input directory and write the result; the file's time is the
/// latest date taken.
pub fn file_processing(
    filename: &str,
    args: &Arguments,
    counter: i64,
    options: &Options,
    console: &Console,
) -> std::io::Result<()> {
    let htmlstring = std::fs::read(filename)?;
    let metadata = std::fs::metadata(filename)?;
    let mut options = options.clone();
    options.source = Some(filename.to_owned());
    let modified = metadata.modified().ok();
    let created = metadata.created().ok();
    let reference = match (created, modified) {
        (Some(created), Some(modified)) => Some(created.min(modified)),
        (one, other) => one.or(other),
    };
    if let Some(reference) = reference {
        let local: chrono::DateTime<chrono::Local> = reference.into();
        options.date_params.max_date = Some(local.format("%Y-%m-%d").to_string());
    }
    let result = examine(Some(Page::Bytes(&htmlstring)), args, Some(&options), None, console);
    write_result(result.as_deref(), args, filename, counter, None, console);
    Ok(())
}

/// Extract from a downloaded page, keep a backup and write the result; the counter of files
/// written after it.
pub fn process_result(
    htmlstring: &str,
    args: &Arguments,
    counter: i64,
    options: &Options,
    url: Option<&str>,
    console: &Console,
) -> i64 {
    let mut fileslug = match url {
        Some(url) if args.name_from_url => generate_url_filename(url),
        _ => String::new(),
    };
    if args.backup_dir.is_some() {
        fileslug = archive_html(htmlstring, args, counter, Some(&fileslug), console);
    }
    let result = examine(Some(Page::Text(htmlstring)), args, Some(options), url, console);
    write_result(result.as_deref(), args, "", counter, Some(&fileslug), console);
    if counter >= 0 && result.as_deref().is_some_and(|result| !result.is_empty()) { counter + 1 } else { counter }
}

/// Download the URLs of the store and process them; the URLs without result and the counter.
pub fn download_queue_processing(
    url_store: &UrlStore,
    args: &Arguments,
    mut counter: i64,
    options: &Options,
    progress: &mut Progress<'_>,
    console: &Console,
) -> (Vec<String>, i64) {
    let mut errors = Vec::new();
    let sleep_time = options.config.get_float("SLEEP_TIME").unwrap_or(5.0);
    while !url_store.done() {
        let bufferlist = load_download_buffer(url_store, sleep_time);
        for (url, result) in buffered_downloads(&bufferlist, args.parallel, Some(options)) {
            match result.filter(|result| !result.is_empty()) {
                Some(result) => counter = process_result(&result, args, counter, options, Some(&url), console),
                None => {
                    console.warning(&format!("No result for URL: {url}"));
                    errors.push(url);
                }
            }
            progress.update();
        }
    }
    (errors, counter)
}

/// The URLs of a website one after the other, waiting before each search but the first: each with
/// what `func` found. With `once`, the home page is searched a single time and its links are
/// filtered for each page URL; a page URL without links is searched on its own, sitemap URLs are
/// processed as such.
pub fn process_website_urls(
    func: &(dyn Fn(&str) -> Vec<String> + Sync),
    urls: &[String],
    sleep_time: f64,
    once: bool,
) -> Vec<(String, Vec<String>)> {
    let pages: Vec<&String> = urls.iter().filter(|url| !crate::sitemaps::is_sitemap_url(url)).collect();
    let once = once && pages.len() > 1;
    let mut links: Option<Vec<String>> = None;
    let mut results = Vec::new();
    let mut searched = false;
    for url in urls {
        // a page URL is first looked up in the links of the home page
        if once && pages.contains(&url) {
            let baseurl = get_base_url(url);
            let is_home = url.chars().count() <= baseurl.chars().count() + 2;
            if links.is_none() {
                if searched {
                    pause(sleep_time);
                }
                links = Some(func(&format!("{baseurl}/")));
                searched = true;
            }
            let all = links.clone().unwrap_or_default();
            let found = if is_home {
                all
            } else {
                let prefix = crate::sitemaps::SCHEME_AND_WWW.replace_all(url, "").into_owned();
                crate::sitemaps::filter_by_prefix(all, Some(&prefix))
            };
            if !found.is_empty() || is_home {
                results.push((url.clone(), found));
                continue;
            }
        }
        if searched {
            pause(sleep_time);
        }
        results.push((url.clone(), func(url)));
        searched = true;
    }
    results
}

/// Search the input URLs for feeds or sitemaps (`--feed`, `--sitemap`, `--explore`), a thread for
/// each website, and process the links found; with `--explore`, crawl the websites without links.
pub fn cli_discovery(args: &Arguments, console: &Console) -> i32 {
    let url_store = match load_input_dict(args, console) {
        Ok(store) => store,
        Err(message) => {
            console.eprint(&format!("{message}\n"));
            return 1;
        }
    };
    let input_urls = url_store.dump_urls();
    if input_urls.is_empty() {
        return 1;
    }
    // only the URLs found are processed
    url_store.reset();
    let options = args_to_extractor(args);
    let config = options.config.clone();
    let sleep_time = config.get_float("SLEEP_TIME").unwrap_or(5.0);
    let external = config.get_bool("EXTERNAL_URLS").unwrap_or(false);
    let target_lang = args.target_language.clone();
    let feed = args.feed;
    // the sitemaps of a website are searched once for all its pages
    let once = !feed;
    let func = move |url: &str| -> Vec<String> {
        if feed {
            crate::feeds::find_feed_urls(url, target_lang.as_deref(), external, Some(sleep_time), &config)
        } else {
            crate::sitemaps::sitemap_search(
                url,
                target_lang.as_deref(),
                external,
                Some(sleep_time),
                crate::sitemaps::MAX_SITEMAPS_SEEN,
                &config,
                None,
            )
        }
    };
    // the URLs of a website go to the same thread
    let mut websites: Vec<(String, Vec<String>)> = Vec::new();
    for url in input_urls {
        let base = get_base_url(&url);
        match websites.iter_mut().find(|(known, _)| *known == base) {
            Some((_, urls)) => urls.push(url),
            None => websites.push((base, vec![url])),
        }
    }
    let mut no_links: Vec<String> = Vec::new();
    let queue = Mutex::new(websites.into_iter().map(|(_, urls)| urls).collect::<Vec<_>>());
    let (sender, receiver) = mpsc::channel::<Vec<(String, Vec<String>)>>();
    std::thread::scope(|scope| {
        for _ in 0..args.parallel {
            let (sender, queue, func) = (sender.clone(), &queue, &func);
            scope.spawn(move || {
                loop {
                    let next = queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).pop();
                    let Some(urls) = next else { break };
                    if sender.send(process_website_urls(func, &urls, sleep_time, once)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        for results in receiver {
            for (url, result) in results {
                // all links blacklisted: no links
                let links = filter_blacklist(&result, args.blacklist.as_ref());
                if links.is_empty() {
                    no_links.push(url);
                    continue;
                }
                url_store.add_urls(&links, &[], false);
                // the store emptied to spare memory
                if args.list && url_store.get_known_domains().len() >= args.parallel {
                    print_unvisited(&url_store, console);
                    url_store.reset();
                    crate::reset_caches();
                }
            }
        }
    });
    let exit_code = url_processing_pipeline(args, &url_store, console);
    // the crawler takes the seeds without links, the worse exit code kept
    if args.explore && !no_links.is_empty() {
        let seeds = add_to_compressed_dict(&no_links, None, None, None, false);
        return exit_code.max(cli_crawler(args, 30, Some(seeds), Some(&options), console));
    }
    // missing links are no download failures
    exit_code.max(i32::from(!no_links.is_empty()))
}

fn print_unvisited(url_store: &UrlStore, console: &Console) {
    let text = url_store.unvisited_urls_text();
    if !text.is_empty() {
        console.print(&format!("{text}\n"));
    }
}

/// A focused crawl of each website of the input (or of `url_store`), at most `n` pages a website;
/// the links found printed.
pub fn cli_crawler(
    args: &Arguments,
    n: usize,
    url_store: Option<UrlStore>,
    options: Option<&Options>,
    console: &Console,
) -> i32 {
    let made;
    let options = match options {
        Some(options) => options,
        None => {
            made = args_to_extractor(args);
            &made
        }
    };
    let mut sleep_time = options.config.get_float("SLEEP_TIME").unwrap_or(5.0);
    let store = match url_store {
        Some(store) => store,
        None => match load_input_dict(args, console) {
            Ok(store) => store,
            Err(message) => {
                console.eprint(&format!("{message}\n"));
                return 1;
            }
        },
    };
    spider::replace_url_store(store);
    let store = spider::url_store();
    let crawl = CrawlOptions {
        lang: args.target_language.clone(),
        config: options.config.clone(),
        blacklist: args.blacklist.iter().flatten().cloned().collect(),
        ..CrawlOptions::default()
    };
    let mut starts: Vec<spider::CrawlParameters> = Vec::new();
    let mut by_base: HashMap<String, usize> = HashMap::new();
    for hostname in store.get_known_domains() {
        let Some(startpage) = store.get_url(&hostname, false) else { continue };
        let Ok(params) = spider::init_crawl(&startpage, &crawl) else { continue };
        // the crawl's site may differ from the host after a move to https, the store may still
        // hold URLs under the first one
        by_base.insert(params.base.clone(), starts.len());
        by_base.entry(get_base_url(&startpage)).or_insert(starts.len());
        starts.push(params);
    }
    // the longest crawl delay of the websites' robots.txt
    if let Some(delay) = starts.iter().map(spider::get_crawl_delay).reduce(f64::max) {
        sleep_time = delay;
    }
    while !store.done() {
        let bufferlist = load_download_buffer(&store, sleep_time);
        for (url, result) in buffered_response_downloads(&bufferlist, args.parallel, Some(options)) {
            let Some(result) = result else { continue };
            // not always one of the crawls, e.g. after a home page moved to another host
            match by_base.get(&get_base_url(&url)) {
                Some(&index) => spider::process_response(Some(&result), &starts[index]),
                None => console.warning(&format!("no crawl parameters for {url}")),
            }
        }
        if store.get_all_counts().iter().any(|count| *count >= n) {
            break;
        }
    }
    console.print(&format!("{}\n", store.dump_urls().join("\n")));
    if starts.is_empty() {
        return 1;
    }
    // start pages that could not be fetched
    let errors: Vec<String> = starts.iter().filter(|params| params.i == 0).map(|params| params.base.clone()).collect();
    define_exit_code(errors.len(), starts.len())
}

/// Print the input URLs whose pages have text to extract (in the target language when it can be
/// told).
pub fn probe_homepage(args: &Arguments, console: &Console) -> i32 {
    let input_urls = match load_input_dict(args, console) {
        Ok(store) => store.dump_urls(),
        Err(message) => {
            console.eprint(&format!("{message}\n"));
            return 1;
        }
    };
    if input_urls.is_empty() {
        return 1;
    }
    let options = args_to_extractor(args);
    let available = crate::utils::detectable_languages();
    let mut errors = 0;
    for (url, result) in buffered_downloads(&input_urls, args.parallel, Some(&options)) {
        let Some(result) = result else {
            errors += 1;
            continue;
        };
        let text = crate::baseline::html2txt(result.as_bytes(), true);
        if !text.is_empty()
            && text.chars().count() > options.min_extracted_size
            && text.chars().any(char::is_alphabetic)
        {
            let language_fits = match &args.target_language {
                None => true,
                Some(_) if !crate::utils::LANGID => true,
                Some(target) if available.as_ref().is_some_and(|known| !known.contains(target)) => true,
                Some(target) => crate::utils::language_classifier(&text, "").as_deref() == Some(target.as_str()),
            };
            if language_fits {
                console.print(&format!("{url}\n"));
            }
        }
    }
    define_exit_code(errors, input_urls.len())
}

/// The exit code for the errors out of the inputs: 0 without errors, 126 for almost all, else 1.
pub fn define_exit_code(errors: usize, total: usize) -> i32 {
    let ratio = if total > 0 { errors as f64 / total as f64 } else { 0.0 };
    if ratio > 0.99 {
        126
    } else if errors > 0 {
        1
    } else {
        0
    }
}

/// List the URLs (`--list`) or download and process them, the failed ones from the Internet
/// Archive with `--archived`.
pub fn url_processing_pipeline(args: &Arguments, url_store: &UrlStore, console: &Console) -> i32 {
    if args.list {
        print_unvisited(url_store, console);
        return 0;
    }
    let options = args_to_extractor(args);
    let url_count = url_store.total_url_number();
    let counter: i64 = if url_count > args.files_per_directory { 0 } else { -1 };
    let (errors, counter) = {
        let mut progress = Progress::new(console, args.progress, Some(url_count), "URL");
        download_queue_processing(url_store, args, counter, &options, &mut progress, console)
    };
    console.debug(&format!("{} / {url_count} URLs could not be found", errors.len()));
    if args.archived && !errors.is_empty() {
        let archive = UrlStore::new(false, None, false, true);
        let archived: Vec<String> = errors.iter().map(|url| format!("https://web.archive.org/web/20/{url}")).collect();
        archive.add_urls(&archived, &[], false);
        let mut progress = Progress::new(console, args.progress, Some(archive.total_url_number()), "URL");
        let (archived_errors, _) = download_queue_processing(&archive, args, counter, &options, &mut progress, console);
        console.debug(&format!("{} archived URLs out of {} could not be found", archived_errors.len(), errors.len()));
        return define_exit_code(archived_errors.len(), url_count);
    }
    define_exit_code(errors.len(), url_count)
}

/// Process a file; a failure as a message, the rest of the batch going on.
pub fn process_file(
    filename: &str,
    args: &Arguments,
    counter: i64,
    options: &Options,
    console: &Console,
) -> Option<String> {
    file_processing(filename, args, counter, options, console)
        .err()
        .map(|error| format!("{filename} {}", os_message(&error)))
}

/// Extract from the files of the input directory in parallel, batch by batch.
pub fn file_processing_pipeline(args: &Arguments, console: &Console) -> i32 {
    file_processing_in_batches(args, console, &|filename, counter, options| {
        process_file(filename, args, counter, options, console)
    })
}

/// `file_processing_pipeline` with each file handed to `process`: batches of
/// `files_per_directory` files, each in a numbered directory once there are more.
pub fn file_processing_in_batches(
    args: &Arguments,
    console: &Console,
    process: &(dyn Fn(&str, i64, &Options) -> Option<String> + Sync),
) -> i32 {
    let per_directory = args.files_per_directory.max(1);
    let mut filecounter: i64 = -1;
    let mut exit_code = 0;
    let options = args_to_extractor(args);
    let mut walk_errors = 0;
    let filelist = generate_filelist(
        args.input_dir.as_deref().unwrap_or("."),
        &[args.output_dir.as_deref(), args.backup_dir.as_deref()],
        &mut |error| {
            console.error(&format!("Cannot read input directory {error}"));
            walk_errors += 1;
        },
    );
    let mut progress = Progress::new(console, args.progress, Some(filelist.len()), "file");
    for batch in filelist.chunks(per_directory) {
        if filecounter < 0 && batch.len() >= per_directory {
            filecounter = 0;
        }
        let queue = Mutex::new(batch.iter().collect::<Vec<_>>());
        let failures: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let done = Mutex::new(0usize);
        std::thread::scope(|scope| {
            for _ in 0..args.parallel.max(1) {
                let (queue, failures, done, options) = (&queue, &failures, &done, &options);
                scope.spawn(move || {
                    loop {
                        let next = queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).pop();
                        let Some(filename) = next else { break };
                        if let Some(error) = process(filename, filecounter, options) {
                            failures.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(error);
                        }
                        *done.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) += 1;
                    }
                });
            }
        });
        for error in failures.into_inner().unwrap_or_default() {
            console.error(&format!("Cannot process file {error}"));
            exit_code = 1;
        }
        for _ in 0..done.into_inner().unwrap_or_default() {
            progress.update();
        }
        if filecounter >= 0 {
            filecounter += batch.len() as i64;
        }
    }
    if walk_errors > 0 { 1 } else { exit_code }
}

/// Do what the arguments ask for; the exit code.
pub fn process_args(mut args: Arguments, console: &Console) -> i32 {
    console.set_level(Level::from_verbosity(args.verbose));
    if let Some(filename) = &args.blacklist_file {
        match load_blacklist(filename) {
            Ok(blacklist) => args.blacklist = Some(blacklist),
            Err(error) => {
                console.eprint(&format!("ERROR: {filename}: {}\n", os_message(&error)));
                return 1;
            }
        }
    }
    // the crawl, the probe and URL lists print to the output
    if !(args.crawl || args.probe || (args.list && args.input_dir.is_none())) {
        for directory in [&args.output_dir, &args.backup_dir].into_iter().flatten() {
            if !check_outputdir_status(directory, console) {
                return 1;
            }
        }
    }
    if args.explore || args.feed || args.sitemap {
        cli_discovery(&args, console)
    } else if args.crawl {
        cli_crawler(&args, 30, None, None, console)
    } else if args.probe {
        probe_homepage(&args, console)
    } else if args.input_dir.is_some() {
        file_processing_pipeline(&args, console)
    } else if args.input_file.is_some() || args.url.is_some() {
        match load_input_dict(&args, console) {
            Ok(store) if store.total_url_number() > 0 => url_processing_pipeline(&args, &store, console),
            Ok(_) => 1,
            Err(message) => {
                console.eprint(&format!("{message}\n"));
                1
            }
        }
    } else {
        let input = console.read_input();
        let result = examine(Some(Page::Bytes(&input)), &args, None, None, console);
        write_result(result.as_deref(), &args, "", -1, None, console);
        0
    }
}

/// Parse the arguments (without the program's name) and do what they ask for; the exit code.
pub fn run(argv: &[String], console: &Console) -> i32 {
    match parse_args(argv, console) {
        Ok(args) => process_args(args, console),
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests;
