//! The fork's tests/cli_tests.py: the command line's arguments and checks, and its processing.
//!
//! In-process runs go through a `Console` writing into buffers, on the fork's canned network
//! (`common::network`); the exit codes are those of the `trafilatura` binary, run against a local
//! server as the fork runs its entry point. Python-only mechanics and what stands for them here:
//! - patched download, search and crawl functions (`buffered_downloads`, `sitemap_search`,
//!   `find_feed_urls`, `url_processing_pipeline`, `cli_crawler`, ...): a transport giving the pages
//!   that make the real functions find what the patch returned, the requests it logs telling what
//!   was searched, downloaded or crawled.
//! - the patched `sleep` and its recorded calls: the waits the network logs.
//! - ConfigParser's and int()'s error messages for a bad settings file: the crate's own messages
//!   for the same faults.
//! - `logging` (levels, `caplog`): the console's level and its messages on the error stream; the
//!   library does not log, so the worker logging of `test_file_worker_logging` (spawn and
//!   forkserver processes) has no counterpart: files are processed by threads of the process.
//! - Python's random generator (`_FILENAME_RANDOM`, `random.getstate()`): the command line's own
//!   generator, and the names given to `get_writable_path_with`.
//! - tqdm: the console's progress bar, written to the error stream.
//! - text streams of Python (encodings, `newline` translation on Windows, `PYTHONIOENCODING`):
//!   the output is bytes, UTF-8, written as they are.
//! - `os.scandir` patched to deny a directory: a directory without permissions.
//! - `monkeypatch.chdir`: paths relative to the process's directory, which no test changes.

#![cfg(feature = "download")]

mod common;

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use common::network::{Answer, Event, Network};
use common::server::{Server, respond};
use trafilatura::cli::{
    self, Arguments, Console, Level, Page, archive_html, args_to_extractor, check_config_file, cli_crawler,
    cli_discovery, define_exit_code, determine_output_path, download_queue_processing, examine, file_processing,
    file_processing_in_batches, file_processing_pipeline, generate_filelist, generate_hash_filename,
    generate_url_filename, get_writable_path, get_writable_path_with, load_blacklist, load_input_dict, load_input_urls,
    parse_args, probe_homepage, process_file, process_result, url_processing_pipeline, write_result,
};
use trafilatura::courlan::UrlStore;
use trafilatura::downloads::{Response, add_to_compressed_dict};
use trafilatura::settings::Format;

const RESOURCES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/resources");
const DOCS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/docs");
const BINARY: &str = env!("CARGO_BIN_EXE_trafilatura");

/// A stream into a shared buffer.
#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Buffer {
    /// What was written since the last call.
    fn take(&self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut *self.0.lock().unwrap())).into_owned()
    }
}

/// A console reading `stdin`, writing into buffers.
fn console(stdin: &[u8]) -> (Console, Buffer, Buffer) {
    let (out, err) = (Buffer::default(), Buffer::default());
    let console = Console::with_streams(
        Box::new(out.clone()),
        Box::new(err.clone()),
        Box::new(std::io::Cursor::new(stdin.to_vec())),
    );
    (console, out, err)
}

fn strings(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|arg| (*arg).to_owned()).collect()
}

/// A run in the process: the exit code, the output, the error stream.
fn run_with(argv: &[&str], stdin: &[u8]) -> (i32, String, String) {
    let (console, out, err) = console(stdin);
    let code = cli::run(&strings(argv), &console);
    (code, out.take(), err.take())
}

fn run(argv: &[&str]) -> (i32, String, String) {
    run_with(argv, b"")
}

/// The arguments parsed and checked.
fn parse(argv: &[&str]) -> Arguments {
    let (console, _, err) = console(b"");
    parse_args(&strings(argv), &console).unwrap_or_else(|code| panic!("exit {code}: {}", err.take()))
}

/// The arguments parsed, and what the parsing wrote to the error stream.
fn parse_noting(argv: &[&str]) -> (Result<Arguments, i32>, String) {
    let (console, _, err) = console(b"");
    let parsed = parse_args(&strings(argv), &console);
    (parsed, err.take())
}

fn quiet() -> (Console, Buffer, Buffer) {
    console(b"")
}

/// A directory of its own for a test, removed afterwards.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "trafilatura-rs-cli-{}-{}-{name}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        // the system's temporary directory can be a link: the canonical path, as Python's tmp_path
        TempDir(path.canonicalize().unwrap())
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn str(&self, name: &str) -> String {
        self.join(name).to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn resource(name: &str) -> String {
    format!("{RESOURCES}/{name}")
}

fn sample_html() -> String {
    std::fs::read_to_string(resource("httpbin_sample.html")).unwrap()
}

fn page(body: &str, url: &str) -> Option<Response> {
    Some(Response::new(body.as_bytes().to_vec(), 200, url))
}

/// The files under a directory with an extension, walked.
fn files_with(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.to_string_lossy().ends_with(extension) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn is_root() -> bool {
    Command::new("id").arg("-u").output().is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == "0")
}

fn chmod(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn test_random_filenames_leave_callers_random_state_unchanged() {
    // the names come from the command line's own generator: each call a fresh path
    let dir = TempDir::new("random");
    let (first, _) = get_writable_path(dir.path().to_str().unwrap(), ".txt");
    std::fs::write(&first, "").unwrap();
    let (second, name) = get_writable_path(dir.path().to_str().unwrap(), ".txt");
    assert_ne!(first, second);
    assert_eq!(name.len(), cli::FILENAME_LEN);
}

#[test]
fn test_version() {
    let _network = Network::canned();
    let (code, out, _) = run(&["--version"]);
    assert_eq!(code, 0);
    let pattern =
        trafilatura::pattern::Pattern::compiled(r"^Trafilatura [0-9]\.[0-9]+\.[0-9] - Rust [0-9]+\.[0-9]+\.[0-9]+");
    assert!(pattern.is_match(&out), "{out}");
}

#[test]
fn test_format_flags() {
    for (id, case) in common::cases("cli_tests", "test_format_flags") {
        let fmt = common::string(&case["fmt"]);
        assert_eq!(parse(&[&format!("--{fmt}")]).output_format.name(), fmt, "{id}");
    }
}

#[test]
fn test_url_filter_values() {
    assert_eq!(parse(&["--url-filter", "test1", "test2"]).url_filter, Some(strings(&["test1", "test2"])));
}

fn mkfifo(path: &Path) {
    assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
}

#[test]
fn test_input_from_pipe() {
    // pipes and /dev/stdin pass the file checks
    for extra in [vec!["-i"], vec!["-u", "https://example.org", "-b"]] {
        let dir = TempDir::new("pipe");
        mkfifo(&dir.join("fifo"));
        let fifo = dir.str("fifo");
        let mut argv = extra.clone();
        argv.push(&fifo);
        parse(&argv);
    }
}

#[test]
fn test_config_file_from_pipe() {
    // the settings file is read several times: a pipe is refused
    let _network = Network::canned();
    let dir = TempDir::new("cfgpipe");
    mkfifo(&dir.join("fifo"));
    let (code, _, err) = run(&["-u", "https://example.org", "--config-file", &dir.str("fifo")]);
    assert_eq!(code, 2);
    assert!(err.contains("--config-file: not a file"), "{err}");
}

#[test]
fn test_input_file_unreadable_parent() {
    if is_root() {
        return;
    }
    let _network = Network::canned();
    let dir = TempDir::new("locked");
    let locked = dir.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("list.txt"), "https://example.org\n").unwrap();
    chmod(&locked, 0);
    let result = run(&["-i", &locked.join("list.txt").to_string_lossy()]);
    chmod(&locked, 0o700);
    let (code, _, err) = result;
    assert_eq!(code, 2);
    assert!(err.contains("-i/--input-file: Permission denied"), "{err}");
}

#[test]
fn test_config_file_malformed_content() {
    // a settings file with bad syntax or values is an argument error; the messages are the crate's
    let _network = Network::canned();
    let messages = [
        ("MIN_OUTPUT_SIZE = 1\n", "a setting before any section header"),
        ("[DEFAULT]\nMIN_EXTRACTED_SIZE = 250.5\n", "MIN_EXTRACTED_SIZE = 250.5: not a whole number"),
        (
            "[DEFAULT]\nEXTENSIVE_DATE_SEARCH = maybe\n",
            "EXTENSIVE_DATE_SEARCH = maybe: not 1, yes, true, on, 0, no, false or off",
        ),
        ("[DEFAULT]\nSLEEP_TIME = abc\n", "SLEEP_TIME = abc: not a number"),
        ("[DEFAULT]\nMAX_REDIRECTS = x\n", "MAX_REDIRECTS = x: not a whole number"),
        ("[DEFAULT]\nSSRF_PROTECTION = maybe\n", "SSRF_PROTECTION = maybe: not 1, yes, true, on, 0, no, false or off"),
    ];
    for (id, case) in common::cases("cli_tests", "test_config_file_malformed_content") {
        let content = common::string(&case["content"]);
        let message = messages.iter().find(|(text, _)| *text == content).map(|(_, message)| *message).unwrap();
        let dir = TempDir::new("badcfg");
        std::fs::write(dir.join("bad.cfg"), &content).unwrap();
        let (code, _, err) = run(&["-u", "https://example.org", "--config-file", &dir.str("bad.cfg")]);
        assert_eq!(code, 2, "{id}");
        assert!(err.contains("--config-file: ") && err.contains(message), "{id}: {err}");
    }
}

#[test]
fn test_config_file_non_utf8() {
    let _network = Network::canned();
    let dir = TempDir::new("nonutf8");
    std::fs::write(dir.join("bad.cfg"), b"[DEFAULT]\nMIN_OUTPUT_SIZE = 1\n\xff\xfe").unwrap();
    let (code, _, err) = run(&["-u", "https://example.org", "--config-file", &dir.str("bad.cfg")]);
    assert_eq!(code, 2);
    assert!(err.contains("--config-file: "), "{err}");
}

#[test]
fn test_unreadable_file() {
    if is_root() {
        return;
    }
    let _network = Network::canned();
    for (option, label) in [("-i", "-i/--input-file"), ("-b", "-b/--blacklist"), ("--config-file", "--config-file")] {
        let dir = TempDir::new("unreadable");
        let unreadable = dir.join("list.txt");
        std::fs::write(&unreadable, "https://example.org\n").unwrap();
        chmod(&unreadable, 0);
        let path = unreadable.to_string_lossy().into_owned();
        let argv: Vec<&str> =
            if option == "-i" { vec![option, &path] } else { vec!["-u", "https://example.org", option, &path] };
        let result = run(&argv);
        chmod(&unreadable, 0o600);
        let (code, _, err) = result;
        assert_eq!(code, 2, "{option}");
        assert!(err.contains(&format!("{label}: cannot read")), "{option}: {err}");
    }
}

#[test]
fn test_verbosity_levels() {
    let _network = Network::canned();
    for (flags, level) in
        [(vec![], Level::Warning), (vec!["-v"], Level::Info), (vec!["-vv"], Level::Debug), (vec!["-vvv"], Level::Debug)]
    {
        let dir = TempDir::new("verbosity");
        let input = dir.path().to_string_lossy().into_owned();
        let mut argv = vec!["--input-dir", input.as_str()];
        argv.extend(flags.iter().copied());
        let (console, _, _) = quiet();
        cli::run(&strings(&argv), &console);
        assert_eq!(console.level(), level, "{flags:?}");
    }
}

#[test]
fn test_seed_filters() {
    // the start URLs of the crawler and the probe go through the blacklist and the URL filter
    let network = Network::canned();
    for filters in [vec!["-b", "blacklist"], vec!["--url-filter", "/news/"]] {
        for option in ["--crawl", "--probe"] {
            let dir = TempDir::new("seeds");
            std::fs::write(dir.join("blacklist"), "https://example.org/start\n").unwrap();
            let blacklist = dir.str("blacklist");
            let mut argv = vec![option, "https://example.org/start"];
            argv.extend(filters.iter().map(|filter| if *filter == "blacklist" { blacklist.as_str() } else { filter }));
            network.log();
            let (code, out, _) = run(&argv);
            // no start URL left: an input error
            assert_eq!(code, 1, "{option} {filters:?}");
            assert!(network.requests().is_empty(), "{option} {filters:?}");
            assert!(out.trim().is_empty());
        }
    }
}

#[test]
fn test_probe_skips_failed_and_short_pages() {
    let network = Network::canned();
    network.replace(Answer(|url: &str| match url {
        "https://example.org/short" => page("<html><body><p>Short text.</p></body></html>", url),
        _ => None,
    }));
    let dir = TempDir::new("probe");
    std::fs::write(dir.join("urls"), "https://example.org/\nhttps://example.org/short\n").unwrap();
    assert!(run(&["--probe", "-i", &dir.str("urls")]).1.trim().is_empty());
}

#[test]
fn test_archived_retry_exit_code() {
    let network = Network::canned();
    let html = sample_html();
    for (id, case) in common::cases("cli_tests", "test_archived_retry_exit_code") {
        let errors: Vec<String> = serde_json::from_value(case["errors"].clone()).unwrap();
        let archived_errors: Vec<String> = serde_json::from_value(case["archived_errors"].clone()).unwrap();
        let expected = case["expected"].as_i64().unwrap() as i32;
        // the downloads that fail: the errors, and their archived copies for the archived errors
        let failing: HashSet<String> = errors.iter().cloned().collect();
        let archived_failing = archived_errors.len();
        let (body, counted) = (html.clone(), Arc::new(AtomicUsize::new(0)));
        network.replace(Answer(move |url: &str| {
            if let Some(original) = url.strip_prefix("https://web.archive.org/web/20/") {
                // the store writes the archived URL's slashes once: https:/example.org/a
                assert!(failing.contains(&original.replacen(":/", "://", 1)), "{original}");
                if counted.fetch_add(1, Ordering::SeqCst) < archived_failing {
                    return None;
                }
                return page(&body, url);
            }
            if failing.contains(url) { None } else { page(&body, url) }
        }));
        let args = parse(&["-u", "https://example.org/a", "--archived", "-o", &TempDir::new("archived").str("out")]);
        let store = add_to_compressed_dict(
            &strings(&["https://example.org/a", "https://example.org/b"]),
            None,
            None,
            None,
            false,
        );
        network.log();
        let (console, _, _) = quiet();
        assert_eq!(url_processing_pipeline(&args, &store, &console), expected, "{id}");
        let archived: Vec<String> =
            network.requests().into_iter().filter(|url| url.starts_with("https://web.archive.org/web/20/")).collect();
        assert_eq!(archived.len(), errors.len(), "{id}");
    }
}

#[test]
fn test_url_filenames_are_portable() {
    let pattern = trafilatura::pattern::Pattern::compiled(r"^[A-Za-z0-9._-]*-[a-f0-9]{16}$");
    for (id, case) in common::cases("cli_tests", "test_url_filenames_are_portable") {
        let (url, prefix) = (common::string(&case["url"]), common::string(&case["prefix"]));
        let filename = generate_url_filename(&url);
        assert!(filename.starts_with(&prefix), "{id}: {filename}");
        assert!(pattern.is_match(&filename), "{id}: {filename}");
        assert!(filename.len() <= 137, "{id}");
        assert_eq!(filename, generate_url_filename(&url), "{id}");
    }
}

#[test]
fn test_url_filename_blake2b_suffix() {
    assert_eq!(generate_url_filename("https://www.example.com/page3"), "www.example.com_page3-67eb6bd757a48a52");
}

#[test]
fn test_url_filenames_distinguish_urls() {
    for (id, case) in common::cases("cli_tests", "test_url_filenames_distinguish_urls") {
        let urls: Vec<String> = serde_json::from_value(case["urls"].clone()).unwrap();
        assert_ne!(
            generate_url_filename(&urls[0]).to_lowercase(),
            generate_url_filename(&urls[1]).to_lowercase(),
            "{id}"
        );
    }
}

#[test]
fn test_url_mode_passes_url() {
    // in URL mode the extraction and the size check get the downloaded URL
    let network = Network::canned();
    let html = sample_html();
    network.replace(Answer(move |url: &str| page(&html, url)));
    let args = parse(&["-u", "https://example.org/page", "--xml", "--with-metadata"]);
    let (console, out, err) = quiet();
    let store = load_input_dict(&args, &console).unwrap();
    assert_eq!(url_processing_pipeline(&args, &store, &console), 0);
    assert!(out.take().contains(r#"url="https://example.org/page""#));
    let options = args_to_extractor(&args);
    assert!(
        examine(Some(Page::Text("<p>x</p>")), &args, Some(&options), Some("https://example.org/short"), &console)
            .is_none()
    );
    assert!(err.take().contains("too small/incorrect for URL https://example.org/short"));
}

#[test]
fn test_url_filenames_write_results() {
    let html = sample_html();
    for backup in [false, true] {
        for counter in [-1i64, 0] {
            let dir = TempDir::new("urlnames");
            let (output_dir, backup_dir) = (dir.join("output"), dir.join("backup"));
            let mut args = parse(&[
                "--name-from-url",
                "-o",
                &output_dir.to_string_lossy(),
                "-u",
                "https://example.org/",
                "--json",
            ]);
            if backup {
                args.backup_dir = Some(backup_dir.to_string_lossy().into_owned());
            }
            let options = args_to_extractor(&args);
            let (console, _, _) = quiet();
            for url in ["https://example.org/a/b", "https://example.org/a_b"] {
                let expected = if counter >= 0 { counter + 1 } else { -1 };
                assert_eq!(process_result(&html, &args, counter, &options, Some(url), &console), expected);
            }
            let files = files_with(&output_dir, ".json");
            assert_eq!(files.len(), 2);
            for file in &files {
                assert!(file.file_name().unwrap().to_string_lossy().starts_with("example.org_a_b-"));
                assert!(std::fs::read_to_string(file).unwrap().contains("Availing himself"));
                let parent = if counter < 0 { output_dir.clone() } else { output_dir.join("1") };
                assert_eq!(file.parent().unwrap(), parent);
                if backup {
                    let relative = file.strip_prefix(&output_dir).unwrap().with_extension("html.gz");
                    let mut saved = String::new();
                    std::io::Read::read_to_string(
                        &mut flate2::read::GzDecoder::new(std::fs::File::open(backup_dir.join(relative)).unwrap()),
                        &mut saved,
                    )
                    .unwrap();
                    assert_eq!(saved, html);
                }
            }
        }
    }
}

#[test]
fn test_hash_output_filename() {
    let args = parse(&["--input-dir", "myinputdir", "-o", "test"]);
    assert_eq!(determine_output_path(&args, "testfile.txt", "", -1, None).0, "test/uOHdo6wKo4IK0pkL.txt");
    assert_eq!(generate_hash_filename(""), "uOHdo6wKo4IK0pkL");
}

#[test]
fn test_archive_html() {
    let dir = TempDir::new("archive");
    let (console, _, _) = quiet();
    let name = archive_html("<p>x</p>", &parse(&["--backup-dir", &dir.str("")]), -1, None, &console);
    let mut saved = String::new();
    std::io::Read::read_to_string(
        &mut flate2::read::GzDecoder::new(std::fs::File::open(dir.join(&format!("{name}.html.gz"))).unwrap()),
        &mut saved,
    )
    .unwrap();
    assert_eq!(saved, "<p>x</p>");
}

#[test]
fn test_writable_path_skips_existing() {
    let dir = TempDir::new("writable");
    let names = || {
        let mut sequence = ["aaaaaaaa", "aaaaaaaa", "bbbbbbbb"].into_iter();
        move || sequence.next().unwrap().to_owned()
    };
    let target = dir.path().to_string_lossy().into_owned();
    let (first, _) = get_writable_path_with(&target, ".txt", names());
    std::fs::write(&first, "").unwrap();
    assert_ne!(get_writable_path_with(&target, ".txt", names()).0, first);
}

#[test]
fn test_unwritable_destination_writes_nothing() {
    let dir = TempDir::new("blocked");
    std::fs::write(dir.join("blocker"), "").unwrap();
    let target = dir.str("blocker/out");
    let (console, _, _) = quiet();
    write_result(Some("text"), &parse(&["-o", &target]), "", -1, None, &console);
    archive_html("<p>x</p>", &parse(&["--backup-dir", &target]), -1, None, &console);
    let entries: Vec<PathBuf> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|entry| entry.path()).collect();
    assert_eq!(entries, [dir.join("blocker")]);
}

#[test]
fn test_url_filenames_cli_download() {
    let _network = Network::canned();
    for batch in [false, true] {
        let dir = TempDir::new("urldownload");
        let output = dir.str("output");
        let input = dir.str("urls.txt");
        let mut argv = vec!["--name-from-url", "-o", output.as_str()];
        if batch {
            std::fs::write(&input, "https://example.org/\nhttps://httpbun.com/html\n").unwrap();
            argv.extend(["-i", input.as_str()]);
        } else {
            argv.extend(["-u", "https://example.org/"]);
        }
        assert_eq!(run(&argv).0, 0);
        let files = files_with(&dir.join("output"), ".txt");
        assert_eq!(files.len(), if batch { 2 } else { 1 });
        let names: Vec<String> =
            files.iter().map(|file| file.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert!(names.iter().any(|name| name.starts_with("example.org-")));
        if batch {
            assert!(names.iter().any(|name| name.starts_with("httpbun.com_html-")));
        }
        assert!(files.iter().all(|file| std::fs::read_to_string(file).unwrap().contains("Availing himself")));
    }
}

#[test]
fn test_url_filenames_ignored_for_list() {
    let _network = Network::canned();
    let (code, out, err) = run(&["--name-from-url", "--list", "-u", "https://example.org/", "-o", "output"]);
    assert_eq!(code, 0);
    assert!(err.contains("--name-from-url"));
    assert_eq!(out.trim(), "https://example.org/");
}

#[test]
fn test_list_ignores_extraction_opts() {
    let (_, err) = parse_noting(&["--list", "--json", "--no-comments", "--with-metadata"]);
    assert!(err.contains("these options are ignored: --no-comments, --output-format, --with-metadata"), "{err}");
}

#[test]
fn test_list_ignores_output_and_tei_opts() {
    let (_, err) = parse_noting(&["--list", "-u", "https://example.org/", "-o", "out", "--validate-tei"]);
    assert!(err.contains("these options are ignored: --output-dir, --validate-tei"), "{err}");
}

#[test]
fn test_list_ignores_target_language() {
    // the language is ignored unless a navigation option filters with it
    let (_, err) = parse_noting(&["--list", "-u", "https://example.org/", "--target-language", "de"]);
    assert!(err.contains("--target-language") && err.contains("ignored"));
    for nav in ["--feed", "--sitemap", "--crawl", "--explore", "--probe"] {
        let (_, err) = parse_noting(&["--list", nav, "https://example.org/x", "--target-language", "de"]);
        assert!(!err.contains("ignored"), "{nav}");
    }
}

#[test]
fn test_help() {
    let _network = Network::canned();
    let (code, out, _) = run(&["--help"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("usage:"));
    assert!(out.contains("--input-dir"));
}

#[test]
fn test_args_to_extractor_kwargs() {
    let options = args_to_extractor(&parse(&["--fast", "--images", "--links", "--no-comments", "--no-tables"]));
    assert!(options.fast && options.images && options.links);
    assert!(!options.comments && !options.tables);
}

fn page_html() -> String {
    let paragraphs: String = (0..5).map(|i| format!("<p>Paragraph {i} {}</p>", "word ".repeat(40))).collect();
    format!("<html><body><article>{paragraphs}</article></body></html>")
}

/// The fork's `cli_server`: pages under /ok, a page too small under /tiny, else 404; its files.
struct CliServer {
    server: Server,
    tmp: TempDir,
}

fn cli_server() -> CliServer {
    let body = page_html();
    let server = Server::start(move |request, stream| {
        let found = request.path.starts_with("/ok") || request.path.starts_with("/tiny");
        let content: &[u8] = if request.path.starts_with("/ok") {
            body.as_bytes()
        } else if request.path.starts_with("/tiny") {
            b"<p>x</p>"
        } else {
            b""
        };
        respond(stream, request, if found { 200 } else { 404 }, &[("Content-Type", "text/html")], content);
        common::server::After::Close
    });
    let base = server.base.clone();
    let tmp = TempDir::new("exit");
    std::fs::write(tmp.join("cfg"), "[DEFAULT]\nSSRF_PROTECTION = off\nSLEEP_TIME = 0\nDOWNLOAD_TIMEOUT = 5\n")
        .unwrap();
    for (name, paths) in [("partial", vec!["ok1", "dead1"]), ("dead", vec!["dead1", "dead2"]), ("empty", vec![])] {
        std::fs::write(tmp.join(name), paths.iter().map(|path| format!("{base}/{path}\n")).collect::<String>())
            .unwrap();
    }
    // nothing listens on port 1: a second host that cannot be reached
    std::fs::write(tmp.join("twohosts"), format!("{base}/ok\nhttp://127.0.0.1:1/\n")).unwrap();
    std::fs::write(tmp.join("header"), format!("# my sites\n{base}/ok\n")).unwrap();
    std::fs::create_dir(tmp.join("in")).unwrap();
    std::fs::write(tmp.join("in/a.html"), page_html()).unwrap();
    std::fs::write(tmp.join("blocker"), "").unwrap();
    CliServer { server, tmp }
}

/// The binary, with the local server's settings unless it reads its input.
fn run_binary(server: &CliServer, argv: &[&str], stdin: Option<&[u8]>) -> std::process::Output {
    let tmp = server.tmp.path().to_string_lossy().into_owned();
    let mut args: Vec<String> =
        argv.iter().map(|arg| arg.replace("{base}", &server.server.base).replace("{tmp}", &tmp)).collect();
    if stdin.is_none() {
        args.extend(["--config-file".to_owned(), server.tmp.str("cfg")]);
    }
    let mut child = Command::new(BINARY)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = child.stdin.take().unwrap();
        let _ = input.write_all(stdin.unwrap_or_default());
    }
    child.wait_with_output().unwrap()
}

#[test]
fn test_cli_exit_codes() {
    // the binary's exit codes: 0 success, 1 some errors, 126 almost all inputs failed, 2 invalid arguments
    let server = cli_server();
    for (id, case) in common::cases("cli_tests", "test_cli_exit_codes") {
        let argv: Vec<String> = serde_json::from_value(case["argv"].clone()).unwrap();
        let expected = case["expected"].as_i64().unwrap() as i32;
        let stdin: Option<Vec<u8>> =
            case["stdin"].get("$bytes").and_then(|bytes| bytes.as_str()).map(|text| text.as_bytes().to_vec());
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        let output = run_binary(&server, &argv, stdin.as_deref());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(expected), "{id}: {}", &stderr[stderr.len().saturating_sub(300)..]);
    }
}

#[test]
fn test_cli_non_ascii_output() {
    // the output is UTF-8 whatever the console's encoding
    let server = cli_server();
    let paragraph = format!("<p>Größe, café, 中文 {}</p>", "mot ".repeat(30));
    let html = format!("<html><body><article>{}</article></body></html>", paragraph.repeat(3));
    let output = run_binary(&server, &[], Some(html.as_bytes()));
    assert_eq!(output.status.code(), Some(0));
    assert!(String::from_utf8(output.stdout).unwrap().contains("Größe, café, 中文"));
}

#[test]
fn test_cli_probe_prints_urls() {
    let server = cli_server();
    let output = run_binary(&server, &["--probe", "-i", "{tmp}/partial"], None);
    let printed: Vec<String> = String::from_utf8_lossy(&output.stdout).split_whitespace().map(str::to_owned).collect();
    assert_eq!(printed, [format!("{}/ok1", server.server.base)]);
}

#[test]
fn test_input_type() {
    let _network = Network::canned();
    assert_eq!(run(&["-u", "http"]).0, 1);
    let args = parse(&["-v"]);
    let (console, _, err) = quiet();
    let gif = std::fs::read(format!("{DOCS}/trafilatura-demo-head.gif")).unwrap();
    assert!(examine(Some(Page::Bytes(&gif)), &args, None, None, &console).is_none());
    let rst = std::fs::read_to_string(format!("{DOCS}/usage.rst")).unwrap();
    assert!(examine(Some(Page::Text(&rst)), &args, None, None, &console).is_none());
    err.take();
    assert!(examine(None, &args, None, None, &console).is_none());
    assert!(err.take().contains("ERROR: empty document"));
    // the file list
    let count = generate_filelist(RESOURCES, &[], &mut |_| {}).len();
    assert!((10..=21).contains(&count), "{count}");
}

#[test]
fn test_cli_stdin() {
    let _network = Network::canned();
    let html = format!("<html><body><article>{}</article></body></html>", "<p>Piped paragraph content.</p>".repeat(5));
    let gzipped = std::fs::read(resource("webpage.html.gz")).unwrap();
    for (input, tail) in [(html.into_bytes(), "Piped paragraph content."), (gzipped, "in deep-red West Virginia.")] {
        let out = run_with(&["-v"], &input).1;
        assert!(out.trim().ends_with(tail), "{}", &out[out.len().saturating_sub(200)..]);
    }
}

#[test]
fn test_sitemap_list() {
    let _network = Network::canned();
    let (code, out, _) = run(&["--sitemap", "https://sitemaps.org/sitemap.xml", "--list", "--parallel", "1"]);
    assert_eq!(code, 0);
    assert!(out.trim().ends_with("https://www.sitemaps.org/zh_TW/terms.html"), "{out}");
}

/// Rows of tab-separated values as Python's csv module writes them (`"` for quotes, doubled
/// inside, records ended by \r\n).
fn read_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let (mut row, mut field) = (Vec::new(), String::new());
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => quoted = false,
            (true, other) => field.push(other),
            (false, '"') if field.is_empty() => quoted = true,
            (false, '\t') => row.push(std::mem::take(&mut field)),
            (false, '\r') if chars.peek() == Some(&'\n') => {}
            (false, '\n') => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            (false, other) => field.push(other),
        }
    }
    rows
}

fn write_csv(rows: &[Vec<String>]) -> String {
    rows.iter()
        .map(|row| {
            let fields: Vec<String> = row
                .iter()
                .map(|field| {
                    if field.contains(['\t', '"', '\r', '\n']) {
                        format!("\"{}\"", field.replace('"', "\"\""))
                    } else {
                        field.clone()
                    }
                })
                .collect();
            format!("{}\r\n", fields.join("\t"))
        })
        .collect()
}

#[test]
fn test_csv_stdout_has_no_blank_records() {
    for output_args in [vec!["--csv"], vec!["--output-format", "csv"]] {
        let dir = TempDir::new("csvout");
        std::fs::create_dir(dir.join("input")).unwrap();
        for number in [1, 2] {
            std::fs::write(
                dir.join(&format!("input/{number}.html")),
                format!("<html><body><article><p>Document {number} with some long enough text, here and there.</p></article></body></html>"),
            )
            .unwrap();
        }
        let input = dir.str("input");
        let mut argv = output_args.clone();
        argv.extend(["--input-dir", input.as_str()]);
        let output = Command::new(BINARY).args(&argv).output().unwrap();
        assert!(output.status.success());
        let stdout = String::from_utf8(output.stdout).unwrap();
        let rows = read_csv(&stdout);
        assert_eq!(rows.iter().map(Vec::len).collect::<Vec<_>>(), [18, 18]);
        let texts: HashSet<&str> = rows.iter().map(|row| row[7].as_str()).collect();
        assert_eq!(
            texts,
            HashSet::from([
                "Document 1 with some long enough text, here and there.",
                "Document 2 with some long enough text, here and there."
            ])
        );
        assert_eq!(stdout, write_csv(&rows));
    }
}

fn csv_rows() -> Vec<Vec<String>> {
    vec![vec!["first\nsecond".to_owned(), "valué".to_owned()], vec!["third".to_owned(), "quoted \"value\"".to_owned()]]
}

#[test]
fn test_csv_stdout_text_capture() {
    // CSV records are written as they are, without a line of their own
    let args = parse(&["--csv"]);
    let (console, out, _) = quiet();
    for row in csv_rows() {
        write_result(Some(&write_csv(&[row])), &args, "", -1, None, &console);
    }
    let serialized = write_csv(&csv_rows());
    assert_eq!(out.take(), serialized);
    write_result(Some(&serialized), &args, "", -1, None, &console);
    assert_eq!(out.take(), serialized);
}

#[test]
fn test_non_csv_stdout_keeps_record_separator() {
    for (id, case) in common::cases("cli_tests", "test_non_csv_stdout_keeps_record_separator") {
        let args = parse(&["--output-format", &common::string(&case["output_format"])]);
        let (console, out, _) = quiet();
        write_result(Some("first"), &args, "", -1, None, &console);
        write_result(Some("second"), &args, "", -1, None, &console);
        assert_eq!(out.take(), "first\nsecond\n", "{id}");
    }
}

#[test]
fn test_csv_file_keeps_serialized_newline() {
    let dir = TempDir::new("csvfile");
    let args = parse(&["--csv", "-o", &dir.str("")]);
    let record = write_csv(&[csv_rows()[0].clone()]);
    let (console, out, _) = quiet();
    write_result(Some(&record), &args, "", -1, Some("record"), &console);
    assert!(out.take().is_empty());
    assert_eq!(std::fs::read(dir.join("record.csv")).unwrap(), record.as_bytes());
}

#[test]
fn test_examine_options() {
    let html = std::fs::read_to_string(resource("http_sample.html")).unwrap();
    let (console, _, _) = quiet();
    let result = examine(Some(Page::Text(&html)), &parse(&["--links", "--images"]), None, None, &console).unwrap();
    assert!(result.contains("[link](testlink.html)"));
    assert!(result.contains("test.jpg"));
    let result = examine(Some(Page::Text(&html)), &parse(&["--html"]), None, None, &console).unwrap();
    assert!(result.starts_with("<html") && result.ends_with("</html>"));
}

#[test]
fn test_input_files_with_bom() {
    let dir = TempDir::new("bom");
    std::fs::write(dir.join("urls.txt"), b"\xef\xbb\xbfhttps://example.org/a\nhttps://example.org/b\n").unwrap();
    let (console, _, _) = quiet();
    assert_eq!(
        load_input_urls(&parse(&["-i", &dir.str("urls.txt")]), &console).unwrap(),
        ["https://example.org/a", "https://example.org/b"]
    );
    std::fs::write(dir.join("blacklist.txt"), b"\xef\xbb\xbfhttps://example.org/a\n").unwrap();
    assert_eq!(load_blacklist(&dir.str("blacklist.txt")).unwrap(), HashSet::from(["https://example.org/a".to_owned()]));
}

#[test]
fn test_input_file_not_utf8() {
    let _network = Network::canned();
    let dir = TempDir::new("notutf8");
    std::fs::write(dir.join("urls"), b"https://example.org/\xe9\n").unwrap();
    let (code, _, err) = run(&["-i", &dir.str("urls")]);
    assert_eq!(code, 1);
    assert!(err.contains("ERROR: system, file type or buffer encoding"));
}

#[test]
fn test_file_processing_continues_after_error() {
    let _network = Network::canned();
    let dir = TempDir::new("continues");
    let source = dir.join("inputs");
    std::fs::create_dir(&source).unwrap();
    let missing = source.join("missing.html");
    std::os::unix::fs::symlink(dir.join("missing-target.html"), &missing).unwrap();
    let valid = source.join("page.html");
    std::fs::copy(resource("httpbin_sample.html"), &valid).unwrap();
    let output = dir.join("output");
    let (source_arg, output_arg) = (source.to_string_lossy().into_owned(), output.to_string_lossy().into_owned());
    let argv = ["--input-dir", source_arg.as_str(), "--output-dir", output_arg.as_str(), "--parallel", "1", "--fast"];
    let (code, _, err) = run(&argv);
    assert_eq!(code, 1);
    assert!(err.contains(&format!("Cannot process file {}", missing.display())), "{err}");
    let results = files_with(&output, ".txt");
    assert_eq!(results.len(), 1);
    assert!(std::fs::read_to_string(&results[0]).unwrap().contains("blacksmith"));
    let args = parse(&argv);
    let options = args_to_extractor(&args);
    let (console, _, _) = quiet();
    assert!(
        process_file(&missing.to_string_lossy(), &args, -1, &options, &console)
            .unwrap()
            .contains(&*missing.to_string_lossy())
    );
    assert!(process_file(&valid.to_string_lossy(), &args, -1, &options, &console).is_none());
}

#[test]
fn test_missing_input_directory_is_logged() {
    let _network = Network::canned();
    let dir = TempDir::new("missingdir");
    let source = dir.str("missing");
    let (_, _, err) = run(&["--input-dir", &source, "--parallel", "1"]);
    assert!(err.contains(&source), "{err}");
}

#[test]
fn test_unreadable_directory_does_not_skip_readable_files() {
    if is_root() {
        return;
    }
    let _network = Network::canned();
    let dir = TempDir::new("unreadabledir");
    let blocked = dir.join("inputs/blocked");
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::create_dir(dir.join("inputs/readable")).unwrap();
    std::fs::copy(resource("httpbin_sample.html"), dir.join("inputs/readable/page.html")).unwrap();
    chmod(&blocked, 0);
    let result =
        run(&["--input-dir", &dir.str("inputs"), "--output-dir", &dir.str("output"), "--parallel", "1", "--fast"]);
    chmod(&blocked, 0o700);
    let (code, _, err) = result;
    assert_eq!(code, 1);
    assert!(err.contains(&*blocked.to_string_lossy()), "{err}");
    let results = files_with(&dir.join("output"), ".txt");
    assert_eq!(results.len(), 1);
    assert!(std::fs::read_to_string(&results[0]).unwrap().contains("blacksmith"));
}

#[test]
fn test_pipeline_excludes_nested_destinations() {
    let dir = TempDir::new("nested");
    for name in ["original.html", "output/old.txt", "backup/page.html", "other/page.html"] {
        let target = dir.join(name);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, "input").unwrap();
    }
    let args = parse(&[
        "--input-dir",
        &dir.str(""),
        "--output-dir",
        &dir.str("output/../output"),
        "--backup-dir",
        &dir.str("backup"),
        "--parallel",
        "1",
    ]);
    let seen = Mutex::new(Vec::new());
    let (console, _, _) = quiet();
    let root = dir.path().to_path_buf();
    let code = file_processing_in_batches(&args, &console, &|filename, _, _| {
        seen.lock().unwrap().push(Path::new(filename).strip_prefix(&root).unwrap().to_string_lossy().into_owned());
        None
    });
    assert_eq!(code, 0);
    assert_eq!(
        seen.into_inner().unwrap().into_iter().collect::<HashSet<_>>(),
        HashSet::from(["original.html".to_owned(), "other/page.html".to_owned()])
    );
}

#[test]
fn test_directory_alias_excludes_nested_destination() {
    for alias_input in [false, true] {
        let dir = TempDir::new("alias");
        let source = dir.join("input");
        let output = source.join("output");
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(source.join("page.html"), "input").unwrap();
        std::fs::write(output.join("old.txt"), "output").unwrap();
        let alias = dir.join("alias");
        std::os::unix::fs::symlink(if alias_input { &source } else { &output }, &alias).unwrap();
        let (input_dir, output_dir) = if alias_input { (alias, output) } else { (source, alias) };
        let files =
            generate_filelist(&input_dir.to_string_lossy(), &[Some(&output_dir.to_string_lossy())], &mut |_| {});
        assert_eq!(files, [input_dir.join("page.html").to_string_lossy().into_owned()], "{alias_input}");
    }
}

#[test]
fn test_file_processing() {
    // one output for each file with text to extract, every resource file goes through
    let dir = TempDir::new("fileprocessing");
    let source = dir.join("in");
    std::fs::create_dir(&source).unwrap();
    let (console, _, _) = quiet();
    let source_arg = source.to_string_lossy().into_owned();
    assert_eq!(file_processing_pipeline(&parse(&["--parallel", "1", "--input-dir", &source_arg]), &console), 0);
    std::fs::copy(resource("httpbin_sample.html"), source.join("page.html")).unwrap();
    std::fs::write(source.join("tiny.html"), "<p>x</p>").unwrap();
    let args = parse(&["--input-dir", &source_arg, "-o", &dir.str("out")]);
    let options = args_to_extractor(&args);
    for file in generate_filelist(&source_arg, &[], &mut |_| {}) {
        file_processing(&file, &args, -1, &options, &console).unwrap();
    }
    let results = files_with(&dir.join("out"), ".txt");
    assert_eq!(results.len(), 1);
    assert!(std::fs::read_to_string(&results[0]).unwrap().contains("blacksmith"));
    let args = parse(&["--parallel", "1", "--input-dir", RESOURCES, "-o", &dir.str("all")]);
    assert_eq!(file_processing_pipeline(&args, &console), 0);
    assert!(!files_with(&dir.join("all"), ".txt").is_empty());
}

#[test]
fn test_counter_directories() {
    // past the files allowed in a directory, numbered subdirectories
    let dir = TempDir::new("counter");
    std::fs::create_dir(dir.join("in")).unwrap();
    for name in ["a.html", "b.html"] {
        std::fs::copy(resource("httpbin_sample.html"), dir.join(&format!("in/{name}"))).unwrap();
    }
    let mut args = parse(&["--input-dir", &dir.str("in"), "-o", &dir.str("out"), "--parallel", "1"]);
    // the fork's test sets MAX_FILES_PER_DIRECTORY to 1
    args.files_per_directory = 1;
    let (console, _, _) = quiet();
    assert_eq!(file_processing_pipeline(&args, &console), 0);
    let mut parents: Vec<String> = files_with(&dir.join("out"), ".txt")
        .iter()
        .map(|file| file.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    parents.sort();
    assert_eq!(parents, ["1", "2"]);
}

#[test]
fn test_progress_requires_tqdm() {
    // the progress bar is the crate's own: --progress is always accepted
    let dir = TempDir::new("progress");
    std::fs::write(dir.join("urls.txt"), "https://example.org/\n").unwrap();
    assert!(parse(&["--progress", "-i", &dir.str("urls.txt")]).progress);
}

#[test]
fn test_url_processing_progress() {
    // the bar counts every URL, downloaded or not
    let network = Network::canned();
    let html = sample_html();
    network.replace(Answer(move |url: &str| if url.ends_with("ok") { page(&html, url) } else { None }));
    let dir = TempDir::new("urlprogress");
    let args = parse(&["--output-dir", &dir.str(""), "--fast", "--progress"]);
    let urls = strings(&["https://a.example.org/ok", "https://b.example.org/missing", "https://c.example.org/ok"]);
    let (console, _, err) = quiet();
    assert_eq!(url_processing_pipeline(&args, &add_to_compressed_dict(&urls, None, None, None, false), &console), 1);
    let err = err.take();
    assert!(err.contains("0/3 URL") && err.contains("3/3 URL"), "{err}");
    assert_eq!(err.matches("/3 URL").count(), 4);
}

#[test]
fn test_archived_retry_progress() {
    // the archived retry has a bar of its own over the URLs that failed
    let network = Network::canned();
    let html = sample_html();
    network.replace(Answer(move |url: &str| {
        if url.ends_with("ok") || url.starts_with("https://web.archive.org/web/20/https://b.") {
            page(&html, url)
        } else {
            None
        }
    }));
    let dir = TempDir::new("archivedprogress");
    let args = parse(&["--output-dir", &dir.str(""), "--fast", "--progress", "--archived"]);
    let urls = strings(&["https://a.example.org/ok", "https://b.example.org/missing", "https://c.example.org/missing"]);
    let (console, _, err) = quiet();
    assert_eq!(url_processing_pipeline(&args, &add_to_compressed_dict(&urls, None, None, None, false), &console), 1);
    let err = err.take();
    assert!(err.contains("3/3 URL") && err.contains("2/2 URL"), "{err}");
    assert_eq!(err.matches("/3 URL").count() - 1 + err.matches("/2 URL").count() - 1, 5);
}

#[test]
fn test_file_processing_progress() {
    // the bar's total comes from the walk: nested outputs left out, walk errors written once
    if is_root() {
        return;
    }
    let dir = TempDir::new("fileprogress");
    let source = dir.join("inputs");
    let blocked = source.join("blocked");
    std::fs::create_dir_all(&blocked).unwrap();
    for name in ["one.html", "two.html", "output/old.html"] {
        std::fs::create_dir_all(source.join(name).parent().unwrap()).unwrap();
        std::fs::copy(resource("httpbin_sample.html"), source.join(name)).unwrap();
    }
    chmod(&blocked, 0);
    let args = parse(&[
        "--input-dir",
        &source.to_string_lossy(),
        "--output-dir",
        &source.join("output").to_string_lossy(),
        "--parallel",
        "1",
        "--progress",
    ]);
    let (console, _, err) = quiet();
    let code = file_processing_pipeline(&args, &console);
    chmod(&blocked, 0o700);
    assert_eq!(code, 1);
    let err = err.take();
    assert!(err.contains("2/2 file"), "{err}");
    assert_eq!(err.matches("/2 file").count(), 3);
    assert_eq!(err.matches("Cannot read input directory").count(), 1);
}

#[test]
fn test_crawling() {
    let network = Network::canned();
    let (console, _, _) = quiet();
    assert_eq!(
        cli_crawler(
            &Arguments { url: Some(" ".to_owned()), crawl: true, ..Arguments::default() },
            30,
            None,
            None,
            &console
        ),
        1
    );
    assert_eq!(run(&["--crawl", "https://httpbun.com/html"]).1, "https://httpbun.com/html\n");
    // links allowed
    let (console, out, _) = quiet();
    cli_crawler(
        &parse(&["--crawl", "https://httpbun.com/links/1/1", "--list", "--parallel", "1"]),
        30,
        None,
        None,
        &console,
    );
    let printed = out.take();
    assert!(
        ["https://httpbun.com/links/1/1\nhttps://httpbun.com/links/1/0\n", "https://httpbun.com/links/1/1\n"]
            .contains(&printed.as_str()),
        "{printed}"
    );
    // no link allowed
    let mut args = parse(&["--crawl", "https://httpbun.com/links/1/1", "--list", "--parallel", "1"]);
    args.url = Some("https://httpbun.com/links/4/4".to_owned());
    cli_crawler(&args, 0, None, None, &console);
    assert!([2, 6].contains(&out.take().split('\n').count()));
    // a page redirected to another host: its links are left out
    let canned = common::network::canned_responses();
    network.replace(Answer(move |url: &str| match url {
        "https://httpbun.com/links/2/0" => {
            page("<html><body><a href='/x'>x</a></body></html>", "https://stray.example/")
        }
        _ => canned.get(url).map(|(body, last)| Response::new(body.clone(), 200, last)),
    }));
    cli_crawler(&parse(&["--crawl", "https://httpbun.com/links/2/2", "--list"]), 30, None, None, &console);
    let store = trafilatura::spider::url_store();
    assert!(store.find_known_urls("https://httpbun.com").iter().any(|url| url == "https://httpbun.com/links/2/0"));
    assert!(store.find_known_urls("https://stray.example").iter().all(|url| !url.ends_with("/x")));
    // exploration (sitemap and crawl)
    drop(store);
    network.replace(Answer({
        let canned = common::network::canned_responses();
        move |url: &str| canned.get(url).map(|(body, last)| Response::new(body.clone(), 200, last))
    }));
    assert_eq!(run(&["--explore", "https://httpbun.com/html", "--list"]).1.trim(), "https://httpbun.com/html");
}

/// A transport serving the canned pages and these; every host is live (an empty page for a URL
/// without a path).
fn serving(pages: Vec<(String, String)>) -> impl Fn(&str) -> Option<Response> + Send + Sync {
    let canned = common::network::canned_responses();
    move |url: &str| match pages.iter().find(|(known, _)| known == url) {
        Some((_, body)) => page(body, url),
        None if url.matches('/').count() == 2 => page("", url),
        None => canned.get(url).map(|(body, last)| Response::new(body.clone(), 200, last)),
    }
}

fn feed_of(links: &[&str]) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><feed xmlns="http://www.w3.org/2005/Atom">{}</feed>"#,
        links.iter().map(|link| format!(r#"<entry><link href="{link}"/></entry>"#)).collect::<String>()
    )
}

fn sitemap_of(links: &[&str]) -> String {
    format!(
        r#"<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">{}</urlset>"#,
        links.iter().map(|link| format!("<url><loc>{link}</loc></url>")).collect::<String>()
    )
}

#[test]
fn test_blacklist_discovered_urls() {
    // the blacklist applies to the URLs feeds, sitemaps and the crawler find
    let network = Network::canned();
    let dir = TempDir::new("blacklistfound");
    std::fs::write(
        dir.join("blacklist.txt"),
        "https://example.org/drop\nhttps://httpbun.com/links/2/0/\nhttps://httpbun.com/html\n",
    )
    .unwrap();
    let blacklist = dir.str("blacklist.txt");
    let found = ["https://example.org/drop", "https://example.org/keep"];
    for (option, pages) in [
        ("--feed", vec![("https://example.org/".to_owned(), feed_of(&found))]),
        ("--sitemap", vec![("https://example.org/sitemap.xml".to_owned(), sitemap_of(&found))]),
    ] {
        network.replace(Answer(serving(pages)));
        let (code, out, _) = run(&[option, "https://example.org/", "--list", "-b", &blacklist]);
        assert_eq!(code, 0, "{option}");
        assert_eq!(out, "https://example.org/keep\n", "{option}");
    }
    network.replace(Answer(serving(Vec::new())));
    // links followed by the crawler
    let out = run(&["--explore", "https://httpbun.com/links/2/2", "--list", "-b", &blacklist]).1;
    assert!(out.contains("https://httpbun.com/links/2/1"), "{out}");
    assert!(!out.contains("https://httpbun.com/links/2/0"), "{out}");
    // the start URL of a crawl
    let (code, out, _) = run(&["--crawl", "https://httpbun.com/html", "--list", "-b", &blacklist]);
    assert_eq!(code, 1);
    assert_eq!(out.trim(), "");
}

#[test]
fn test_probing() {
    let _network = Network::canned();
    let url = "https://example.org/";
    let conf = resource("zerolength.cfg");
    let argv = ["--probe", url, "--config-file", conf.as_str(), "--target-language"];
    if trafilatura::utils::LANGID {
        assert_eq!(run(&[&argv[..], &["de"]].concat()).1.trim(), "");
    }
    assert_eq!(run(&[&argv[..], &["en"]].concat()).1.trim(), url);
}

#[test]
fn test_probing_wrong_language() {
    // a page in another language than the target is not printed
    let network = Network::canned();
    let html = format!("<html><body><p>{}</p></body></html>", "Some English text. ".repeat(20));
    network.replace(Answer(move |url: &str| page(&html, url)));
    let (console, out, _) = quiet();
    assert_eq!(probe_homepage(&parse(&["--probe", "https://example.org/", "--target-language", "de"]), &console), 0);
    if trafilatura::utils::LANGID {
        assert_eq!(out.take(), "");
    }
}

#[test]
fn test_probing_undetectable_language() {
    // a target language the detector cannot give does not filter
    let network = Network::canned();
    let html = format!("<html><body><p>{}</p></body></html>", "Some English text. ".repeat(20));
    network.replace(Answer(move |url: &str| page(&html, url)));
    let (console, out, _) = quiet();
    assert_eq!(probe_homepage(&parse(&["--probe", "https://example.org/", "--target-language", "zz"]), &console), 0);
    assert_eq!(out.take(), "https://example.org/\n");
}

#[test]
fn test_keep_dirs_local_batch() {
    // kept paths are relative to the input directory, under the output directory
    let dir = TempDir::new("keepdirs");
    let output_dir = dir.join("output");
    for relative_input in [false, true] {
        let input_arg = if relative_input { "input".to_owned() } else { dir.str("input") };
        let args = parse(&["--input-dir", &input_arg, "--output-dir", &output_dir.to_string_lossy(), "--keep-dirs"]);
        for relative_path in ["article.html", "nested/article.txt"] {
            let (output_path, destination_dir) =
                determine_output_path(&args, &format!("{input_arg}/{relative_path}"), "", -1, None);
            let expected = output_dir.join(Path::new(relative_path).with_extension("txt"));
            assert_eq!(output_path, expected.to_string_lossy(), "{relative_input}");
            assert_eq!(destination_dir, expected.parent().unwrap().to_string_lossy(), "{relative_input}");
        }
    }
}

#[test]
fn test_keep_dirs_never_overwrites_input_file() {
    // an input file whose output path is the file itself is left with an error, the rest written
    for output_format in ["html", "xml"] {
        let dir = TempDir::new("overwrite");
        let source = dir.join("in");
        std::fs::create_dir_all(source.join("nested")).unwrap();
        let html = std::fs::read(resource("httpbin_sample.html")).unwrap();
        let clashing = source.join(format!("a.{output_format}"));
        std::fs::write(&clashing, &html).unwrap();
        std::fs::write(source.join("nested/b.htm"), &html).unwrap();
        let source_arg = source.to_string_lossy().into_owned();
        let args = parse(&[
            "--input-dir",
            &source_arg,
            "-o",
            &source_arg,
            "--keep-dirs",
            &format!("--{output_format}"),
            "--parallel",
            "1",
            "--fast",
        ]);
        let (console, _, err) = quiet();
        assert_eq!(file_processing_pipeline(&args, &console), 0);
        assert_eq!(std::fs::read(&clashing).unwrap(), html);
        assert!(
            err.take()
                .contains(&format!("Skipping {}: the output path would overwrite the input file", clashing.display()))
        );
        assert!(
            std::fs::read_to_string(source.join(format!("nested/b.{output_format}"))).unwrap().contains("blacksmith")
        );
    }
}

#[test]
fn test_unwritable_output_dir_stops_early() {
    let _network = Network::canned();
    for option in ["-o", "--backup-dir"] {
        let dir = TempDir::new("stopsearly");
        std::fs::write(dir.join("blocker"), "").unwrap();
        std::fs::copy(resource("httpbin_sample.html"), dir.join("page.html")).unwrap();
        let (code, out, err) = run(&["--input-dir", &dir.str(""), option, &dir.str("blocker/out")]);
        assert_eq!(code, 1, "{option}");
        // nothing processed
        assert!(out.is_empty() && err.contains("Destination directory cannot be created"), "{option}: {err}");
    }
}

#[test]
fn test_printing_modes_create_no_output_dir() {
    let _network = Network::canned();
    for option in ["--crawl", "--probe"] {
        let dir = TempDir::new("printing");
        assert_eq!(run(&[option, "https://example.org/", "-o", &dir.str("out")]).0, 0, "{option}");
        assert!(!dir.join("out").exists(), "{option}");
    }
}

#[test]
fn test_crawler_skips_domains_without_start_page() {
    // discarded hosts and hosts whose URLs were all visited are not crawled
    let network = Network::canned();
    let store = UrlStore::new(false, None, false, true);
    store.add_urls(&strings(&["https://discarded.org/x"]), &[], false);
    store.discard(&strings(&["https://discarded.org"]));
    store.add_urls(&strings(&["https://visited.org/x"]), &[], true);
    network.log();
    let (console, _, _) = quiet();
    assert_eq!(cli_crawler(&Arguments::default(), 30, Some(store), None, &console), 1);
    // no crawl started: not even robots.txt was asked for
    assert!(network.requests().is_empty());
}

#[test]
fn test_cli_stdin_rejected() {
    let _network = Network::canned();
    assert!(run_with(&[], b"<p>x</p>").2.contains("ERROR: file size"));
}

#[test]
fn test_invalid_args_exit_code() {
    let _network = Network::canned();
    for (id, case) in common::cases("cli_tests", "test_invalid_args_exit_code") {
        let argv: Vec<String> = serde_json::from_value::<Vec<String>>(case["argv"].clone())
            .unwrap()
            .into_iter()
            .map(|arg| match arg.find("/tests/resources/") {
                Some(at) => resource(&arg[at + "/tests/resources/".len()..]),
                None => arg,
            })
            .collect();
        let message = common::string(&case["message"]);
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        let (code, _, err) = run(&argv);
        assert_eq!(code, 2, "{id}");
        assert!(err.contains(&message), "{id}: {err}");
    }
}

#[test]
fn test_navigation_url_forms() {
    let list = resource("list-process.txt");
    for option in ["--feed", "--sitemap", "--crawl", "--explore", "--probe"] {
        for argv in [
            vec![option, "https://example.org"],
            vec![option, "-u", "https://example.org"],
            vec![option, "", "-u", "https://example.org"],
        ] {
            let args = parse(&argv);
            assert_eq!(args.url.as_deref(), Some("https://example.org"), "{argv:?}");
            let set = [args.feed, args.sitemap, args.crawl, args.explore, args.probe];
            assert_eq!(set.iter().filter(|set| **set).count(), 1);
        }
        let args = parse(&[option, "", "-i", &list]);
        assert!(args.url.is_none());
        let name = &option[2..];
        let flag = match name {
            "feed" => args.feed,
            "sitemap" => args.sitemap,
            "crawl" => args.crawl,
            "explore" => args.explore,
            _ => args.probe,
        };
        assert!(flag, "{option}");
    }
}

#[test]
fn test_input_file_first_token() {
    let dir = TempDir::new("firsttoken");
    let urls = dir.join("urls.txt");
    std::fs::write(
        &urls,
        "https://example.org/a some note\n\n  https://example.org/b\tnote\nhttps://example.org/c\u{a0}d\n",
    )
    .unwrap();
    let args = parse(&["-i", &urls.to_string_lossy()]);
    let (console, _, err) = quiet();
    assert_eq!(
        load_input_urls(&args, &console).unwrap(),
        ["https://example.org/a", "https://example.org/b", "https://example.org/c\u{a0}d"]
    );
    std::fs::write(&urls, "\n  \n").unwrap();
    assert!(load_input_urls(&args, &console).unwrap().is_empty());
    assert!(err.take().contains("No input provided"));
}

#[test]
fn test_keep_dirs_strips_extensions() {
    // only a last extension in small letters goes, so distinct inputs keep distinct outputs
    let dir = TempDir::new("strip");
    let args = parse(&["--input-dir", &dir.str(""), "-o", &dir.str("out"), "--keep-dirs"]);
    for (name, expected) in [
        ("c.html", "c.txt"),
        ("c.html.gz", "c.html.txt"),
        ("Mr.Smith", "Mr.Smith.txt"),
        ("v1.2.htm", "v1.2.txt"),
        ("a.gz", "a.txt"),
    ] {
        let (output_path, _) = determine_output_path(&args, &dir.str(name), "", -1, None);
        assert_eq!(Path::new(&output_path).file_name().unwrap().to_string_lossy(), expected);
    }
}

#[test]
fn test_list_input_dir_notice() {
    let (_, err) = parse_noting(&["--input-dir", ".", "--list", "--json"]);
    assert!(err.contains("--list has no effect on --input-dir"));
    assert!(!err.contains("options are ignored"));
}

#[test]
fn test_discovery_processes_found_urls_only() {
    let network = Network::canned();
    let found = ["https://example.org/news/a", "https://example.org/news/b"];
    let html = sample_html();
    for list_mode in [false, true] {
        let pages = vec![("https://example.org/sitemap.xml".to_owned(), sitemap_of(&found))];
        let serve = serving(pages);
        let body = html.clone();
        network.replace(Answer(move |url: &str| if url.contains("/news/") { page(&body, url) } else { serve(url) }));
        network.log();
        let mut argv = vec!["--sitemap", "https://example.org/sitemap.xml"];
        if list_mode {
            argv.push("--list");
        }
        let dir = TempDir::new("foundonly");
        let output = dir.str("out");
        if !list_mode {
            argv.extend(["-o", output.as_str()]);
        }
        let (console, out, _) = quiet();
        assert_eq!(cli_discovery(&parse(&argv), &console), 0);
        let downloaded: Vec<String> = network.requests().into_iter().filter(|url| url.contains("/news/")).collect();
        let mut processed: Vec<String> =
            downloaded.into_iter().chain(out.take().split_whitespace().map(str::to_owned)).collect();
        processed.sort();
        assert_eq!(processed, found, "{list_mode}");
    }
}

#[test]
fn test_discovery_without_links_exit_code() {
    // seeds without links are errors but no download failures: exit 1, never 126
    let network = Network::canned();
    let html = sample_html();
    for option in ["--feed", "--sitemap"] {
        for with_links in [false, true] {
            let dir = TempDir::new("nolinks");
            std::fs::write(dir.join("seeds"), "https://a.org/\nhttps://b.org/\n").unwrap();
            let mut pages = Vec::new();
            if with_links {
                if option == "--feed" {
                    pages.push(("https://a.org/".to_owned(), feed_of(&["https://a.org/x"])));
                } else {
                    pages.push(("https://a.org/sitemap.xml".to_owned(), sitemap_of(&["https://a.org/x"])));
                }
                pages.push(("https://a.org/x".to_owned(), html.clone()));
            }
            network.replace(Answer(serving(pages)));
            let output = dir.str("out");
            let (console, _, _) = quiet();
            assert_eq!(
                cli_discovery(&parse(&[option, "-i", &dir.str("seeds"), "-o", &output]), &console),
                1,
                "{option} {with_links}"
            );
        }
    }
}

#[test]
fn test_url_filter_discarding_all_inputs() {
    let network = Network::canned();
    network.log();
    let (console, _, err) = quiet();
    assert_eq!(cli_discovery(&parse(&["--sitemap", "https://example.org/", "--url-filter", "/news/"]), &console), 1);
    assert!(network.requests().is_empty());
    assert!(err.take().contains("No input URL left"));
}

#[test]
fn test_config_file_with_bom() {
    let dir = TempDir::new("cfgbom");
    let conf = dir.join("bom.cfg");
    std::fs::write(&conf, "\u{feff}[DEFAULT]\nMIN_OUTPUT_SIZE = 12345\n").unwrap();
    assert_eq!(trafilatura::config::Config::from_file(&conf).unwrap().get_int("MIN_OUTPUT_SIZE"), Some(12345));
    assert_eq!(check_config_file(&conf.to_string_lossy()).unwrap().get_int("MIN_OUTPUT_SIZE"), Some(12345));
}

#[test]
fn test_discovery_duplicate_links() {
    // a seed whose links were found for another seed has links
    let network = Network::canned();
    let html = sample_html();
    for option in ["--sitemap", "--explore"] {
        let dir = TempDir::new("duplicate");
        std::fs::write(dir.join("seeds.txt"), "https://example.org/a\nhttps://example.org/b\n").unwrap();
        let links = ["https://example.org/x", "https://example.org/y"];
        let pages = vec![
            ("https://example.org/sitemap.xml".to_owned(), sitemap_of(&links)),
            ("https://example.org/x".to_owned(), html.clone()),
            ("https://example.org/y".to_owned(), html.clone()),
        ];
        network.replace(Answer(serving(pages)));
        network.log();
        let output = dir.str("out");
        let (console, _, _) = quiet();
        assert_eq!(
            cli_discovery(&parse(&["-i", &dir.str("seeds.txt"), option, "--parallel", "1", "-o", &output]), &console),
            0,
            "{option}"
        );
        let requests = network.requests();
        // no crawl: the seeds themselves were not fetched
        assert!(!requests.iter().any(|url| url.ends_with("/a") || url.ends_with("/b")), "{option}: {requests:?}");
        let mut downloaded: Vec<&String> = requests.iter().filter(|url| links.contains(&url.as_str())).collect();
        downloaded.sort();
        assert_eq!(downloaded, links.iter().collect::<Vec<_>>(), "{option}");
    }
}

#[test]
fn test_explore_crawls_seeds_without_links() {
    // only the seeds left without links after the blacklist are crawled, also after --list emptied the store
    let network = Network::canned();
    let html = sample_html();
    for list_mode in [false, true] {
        let dir = TempDir::new("explore");
        std::fs::write(
            dir.join("seeds.txt"),
            "https://a.org/\nhttps://b.org/\nhttps://nolinks.org/\nhttps://blocked.org/\n",
        )
        .unwrap();
        std::fs::write(dir.join("blacklist.txt"), "https://blocked.org/page\n").unwrap();
        let mut pages = Vec::new();
        for host in ["a.org", "b.org", "blocked.org"] {
            pages.push((format!("https://{host}/sitemap.xml"), sitemap_of(&[&format!("https://{host}/page")])));
            pages.push((format!("https://{host}/page"), html.clone()));
        }
        // the home pages the crawler starts from
        for host in ["blocked.org", "nolinks.org"] {
            pages.push((format!("https://{host}/"), html.clone()));
        }
        network.replace(Answer(serving(pages)));
        network.log();
        let output = dir.str("out");
        let seeds = dir.str("seeds.txt");
        let blacklist = dir.str("blacklist.txt");
        let mut argv = vec!["-i", seeds.as_str(), "-b", blacklist.as_str(), "--explore", "--parallel", "1"];
        if list_mode {
            argv.push("--list");
        } else {
            argv.extend(["-o", output.as_str()]);
        }
        let mut args = parse(&argv);
        args.blacklist = Some(load_blacklist(&blacklist).unwrap());
        let (console, _, _) = quiet();
        assert_eq!(cli_discovery(&args, &console), 0, "{list_mode}");
        // the crawler fetched the start pages of the seeds without links
        let mut crawled: Vec<String> = network.requests().into_iter().filter(|url| url.ends_with(".org/")).collect();
        crawled.sort();
        crawled.dedup();
        assert_eq!(crawled, ["https://blocked.org/", "https://nolinks.org/"], "{list_mode}");
    }
}

#[test]
fn test_discovery_waits_between_urls_of_a_website() {
    // the input URLs of a website are searched one after the other, with a wait in between
    let network = Network::canned();
    for (seeds, same_site) in [
        (["https://example.org/en/sitemap.xml", "https://example.org/de/sitemap.xml"], true),
        (["https://example.org/en/sitemap.xml", "https://example.com/de/sitemap.xml"], false),
    ] {
        let dir = TempDir::new("waits");
        std::fs::write(dir.join("seeds.txt"), seeds.join("\n")).unwrap();
        // the hosts are live, their sitemaps cannot be fetched
        network.replace(Answer(|url: &str| (!url.contains("sitemap")).then(|| Response::new(Vec::new(), 200, url))));
        network.log();
        let (console, _, _) = quiet();
        cli_discovery(&parse(&["--sitemap", "-i", &dir.str("seeds.txt"), "--parallel", "2"]), &console);
        let log: Vec<String> = network
            .log()
            .into_iter()
            .map(|event| match event {
                Event::Get(url) => url,
                Event::Wait(_) => "sleep".to_owned(),
            })
            .collect();
        if same_site {
            assert_eq!(log, [seeds[0], "sleep", seeds[1]]);
        } else {
            let mut sorted = log;
            sorted.sort();
            let mut expected = seeds.map(str::to_owned).to_vec();
            expected.sort();
            assert_eq!(sorted, expected);
        }
    }
}

const ROBOTS: &str = "https://example.org/robots.txt";
const MAIN: &str = "https://example.org/sitemap.xml";
const OTHER: &str = "https://example.org/other-sitemap.xml";

/// `--sitemap --list` on the seeds over the given pages: the exit code, the URLs listed, sorted and
/// each once (the fork's test reads the store, which holds each once; `--list` with one worker
/// prints the store after each batch), and the network's log (downloads and waits).
fn discover(seeds: &[&str], pages: Vec<(String, String)>, network: &Network) -> (i32, Vec<String>, Vec<String>) {
    let dir = TempDir::new("once");
    std::fs::write(dir.join("seeds.txt"), seeds.join("\n")).unwrap();
    network.replace(common::network::Pages::new(pages).0);
    network.log();
    let (console, out, _) = quiet();
    let code =
        cli_discovery(&parse(&["--sitemap", "-i", &dir.str("seeds.txt"), "--parallel", "1", "--list"]), &console);
    let mut found: Vec<String> = out.take().lines().map(str::to_owned).collect();
    found.sort();
    found.dedup();
    let log = network
        .log()
        .into_iter()
        .map(|event| match event {
            Event::Get(url) => url,
            Event::Wait(_) => "sleep".to_owned(),
        })
        .collect();
    (code, found, log)
}

#[test]
fn test_discovery_searches_sitemaps_once_per_website() {
    // the robots.txt and sitemaps of a website are downloaded once for all its input URLs
    let network = Network::canned();
    let all = sitemap_of(&["https://example.org/en/a", "https://example.org/de/b", "https://example.org/fr/c"]);
    let pages = || {
        vec![
            (ROBOTS.to_owned(), format!("Sitemap: {MAIN}")),
            (MAIN.to_owned(), all.clone()),
            (OTHER.to_owned(), sitemap_of(&["https://example.org/other"])),
        ]
    };
    for (seeds, fetched, links, exit_code) in [
        // one search for the website, each input URL filtered on its own (and searched again without links)
        (vec!["https://example.org/en/", "https://example.org/de/"], vec![ROBOTS, MAIN], vec!["/en/a", "/de/b"], 0),
        (
            vec!["https://example.org/en/", "https://example.org/xx/"],
            vec![ROBOTS, MAIN, ROBOTS, MAIN],
            vec!["/en/a"],
            1,
        ),
        (
            vec!["https://example.org/", "https://example.org/en/"],
            vec![ROBOTS, MAIN],
            vec!["/en/a", "/de/b", "/fr/c"],
            0,
        ),
        // sitemap URLs are processed as before
        (vec![OTHER], vec![OTHER], vec!["/other"], 0),
        (vec!["https://example.org/de/", OTHER], vec![ROBOTS, MAIN, OTHER], vec!["/de/b", "/other"], 0),
    ] {
        let (code, found, log) = discover(&seeds, pages(), &network);
        let mut downloads: Vec<String> = log.into_iter().filter(|entry| entry != "sleep").collect();
        downloads.sort();
        let mut fetched: Vec<String> = fetched.into_iter().map(str::to_owned).collect();
        fetched.sort();
        assert_eq!(downloads, fetched, "{seeds:?}");
        let mut links: Vec<String> = links.into_iter().map(|path| format!("https://example.org{path}")).collect();
        links.sort();
        assert_eq!(found, links, "{seeds:?}");
        assert_eq!(code, exit_code, "{seeds:?}");
    }
}

#[test]
fn test_discovery_falls_back_to_a_search_for_the_url() {
    // without robots.txt the website search stops at the first sitemap with links, other sections
    // are searched on their own
    let network = Network::canned();
    let pages = vec![
        (MAIN.to_owned(), sitemap_of(&["https://example.org/de/b"])),
        ("https://example.org/sitemap_index.xml".to_owned(), sitemap_of(&["https://example.org/en/a"])),
    ];
    let (code, found, _) = discover(&["https://example.org/de/", "https://example.org/en/"], pages, &network);
    assert_eq!(code, 0);
    assert_eq!(found, ["https://example.org/de/b", "https://example.org/en/a"]);
}

#[test]
fn test_discovery_waits_after_a_sitemap_url() {
    // pages searched after a sitemap URL of the same website are not searched without waiting
    let network = Network::canned();
    let pages = vec![
        (ROBOTS.to_owned(), format!("Sitemap: {MAIN}")),
        (MAIN.to_owned(), sitemap_of(&["https://example.org/de/b", "https://example.org/en/a"])),
        (OTHER.to_owned(), sitemap_of(&["https://example.org/other"])),
    ];
    let (_, _, log) = discover(&[OTHER, "https://example.org/de/", "https://example.org/en/"], pages, &network);
    assert_eq!(log, [OTHER, "sleep", ROBOTS, MAIN]);
}

#[test]
fn test_queue_cli() {
    // the command-line part of the fork's downloads test_queue
    let _network = Network::canned();
    let (console, _, _) = quiet();
    let store = add_to_compressed_dict(&strings(&["https://www.example.org/"]), None, None, None, false);
    assert_eq!(url_processing_pipeline(&parse(&["--list"]), &store, &console), 0);
    let mut args = parse(&["-v"]);
    args.archived = true;
    args.config_file = Some(resource("newsettings.cfg"));
    let mut options = args_to_extractor(&args);
    options.config.set("SLEEP_TIME", "0.2");
    let inputurls: Vec<String> =
        [301, 304, 200, 300, 400, 505].iter().map(|status| format!("https://httpbun.com/status/{status}")).collect();
    let store = add_to_compressed_dict(&inputurls, None, None, None, false);
    let mut progress = cli::Progress::new(&console, false, None, "URL");
    let (errors, counter) = download_queue_processing(&store, &args, -1, &options, &mut progress, &console);
    assert_eq!(errors.len(), 5);
    assert_eq!(counter, -1);
    assert_eq!(define_exit_code(errors.len(), inputurls.len()), 1);
    let _ = Format::Txt;
}

#[test]
fn test_cli_crawler_crawl_delay() {
    // cli_crawler waits the longest Crawl-delay across the configured USER_AGENTS (#1204); the
    // fork records the wait given to load_download_buffer, here the first wait the network logs
    // (shorter delays than the fork's, as the store's clock is the real one)
    let network = Network::canned();
    for (robots, user_agents, expected) in [
        ("User-agent: *\nCrawl-delay: 1", "", 1.0),
        ("User-agent: mybot\nCrawl-delay: 1\nUser-agent: *\nCrawl-delay: 0", "mybot/1.0", 1.0),
        ("User-agent: *\nDisallow: /private", "", 0.2),
    ] {
        network.replace(Answer(move |url: &str| match url {
            "https://example.org/robots.txt" => page(robots, url),
            "https://example.org/" => page(r#"<html><body><a href="/p1">link</a></body></html>"#, url),
            _ => page("<html><body><p>page</p></body></html>", url),
        }));
        network.log();
        let mut options = args_to_extractor(&Arguments::default());
        options.config.set("SLEEP_TIME", "0.2");
        options.config.set("USER_AGENTS", user_agents);
        let store = UrlStore::new(false, None, false, true);
        store.add_urls(&["https://example.org/".to_owned()], &[], false);
        let (console, _, _) = quiet();
        let args = parse(&["--crawl", "https://example.org/", "--parallel", "1", "--list"]);
        cli_crawler(&args, 2, Some(store), Some(&options), &console);
        let first_wait = network.log().into_iter().find_map(|event| match event {
            Event::Wait(seconds) => Some(seconds),
            Event::Get(_) => None,
        });
        assert_eq!(first_wait, Some(expected), "{robots:?} {user_agents:?}");
    }
}

#[test]
fn test_cli_links_reference() {
    // --links takes 'reference' without breaking the bare flag
    assert!(!parse(&[]).links);
    let plain = parse(&["--links"]);
    assert!(plain.links && !plain.link_references);
    let ref_args = parse(&["--links", "reference"]);
    assert!(ref_args.links && ref_args.link_references);
    assert!(args_to_extractor(&ref_args).link_references);
    let (code, _, err) = run(&["--links", "invalid"]);
    assert_eq!(code, 2);
    assert!(err.contains("invalid choice: 'invalid' (choose from 'reference')"), "{err}");
    let html = format!(
        "<html><body><article><p>See <a href=\"https://a.org/x\">one</a> and <a href=\"https://a.org/x\">again</a>. {}</p></article></body></html>",
        "word ".repeat(60)
    );
    let (console, _, _) = quiet();
    let out = examine(Some(Page::Text(&html)), &ref_args, None, None, &console).unwrap();
    assert!(out.contains("[one][1]") && out.contains("[again][1]"), "{out}");
    assert!(out.ends_with("\n\n[1]: https://a.org/x"), "{out}");
}
