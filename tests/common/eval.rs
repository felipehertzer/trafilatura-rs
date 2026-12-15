//! The evaluation of the extraction (the fork's tests/eval_common.py and tests/eval_gate.py): the
//! annotated corpus, its scoring by substring matching, the F1 floors the gate holds with a
//! digest of the corpus, the metadata floors, and the F1 per language as a report.
//!
//! The pages in `tests/data/eval` are gzipped: a file ending in `.gz` is read decompressed.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use trafilatura::pattern::Pattern;
use trafilatura::{Args, MetadataOptions, extract_metadata};

/// The corpus, its annotations and baselines.
pub const HERE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data");
pub const BASELINE_FILE: &str = "eval_baseline.json";
pub const META_BASELINE_FILE: &str = "eval_meta_baseline.json";
/// The annotations of a side of a document, at most: no document weighs too much.
pub const MAX_CHUNKS: usize = 6;
/// The metadata fields scored; empty gold values are not annotated and left out.
pub const META_FIELDS: [&str; 5] = ["title", "author", "date", "tags", "categories"];
/// One flipped segment moves F1 by ~0.0002: no failure on measurement noise.
pub const EPSILON: f64 = 0.0005;
/// The scores' names, in `ConfusionMatrix::scores` order.
pub const METRICS: [&str; 4] = ["precision", "recall", "accuracy", "f1"];
/// Languages with fewer pages are pooled as "other" in the per-language report.
pub const MIN_LANG_PAGES: usize = 10;

/// The extractions gated: without and with the fallback extractors.
pub const RUNNERS: [&str; 2] = ["fast", "fallback"];

/// A runner's extraction of a document.
pub fn run_runner(name: &str, htmlbinary: &[u8]) -> Option<String> {
    let options = Args {
        fast: name == "fast",
        include_comments: false,
        include_tables: true,
        include_formatting: Some(false),
        ..Args::default()
    }
    .options();
    trafilatura::extract(htmlbinary, &options, &[], None)
}

/// The annotations of `path`, or of `path/evaldata.json` for a directory.
pub fn load_evaldata(path: &Path) -> std::io::Result<Map<String, Value>> {
    let path = if path.is_dir() { path.join("evaldata.json") } else { path.to_path_buf() };
    let text = std::fs::read_to_string(path)?;
    serde_json::from_str(&text).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

static WHITESPACE: std::sync::LazyLock<Pattern> = std::sync::LazyLock::new(|| Pattern::compiled(r"\s+"));

/// Whitespace made single, so that its variants cost no recall.
pub fn norm(text: &str) -> String {
    WHITESPACE.replace_all(text, " ").trim_matches(trafilatura::utils::py_isspace).to_owned()
}

/// The form of `extract()`'s output: NFC, the characters that do not print left out except the
/// zero-width joiners.
pub fn canonical(text: &str) -> String {
    trafilatura::utils::normalize_unicode(&trafilatura::utils::remove_control_characters(text))
}

/// Whether a value is empty as Python's truth test sees it: no date to check.
fn falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(flag) => !flag,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(items) => items.is_empty(),
    }
}

/// A date written YYYY-MM-DD that exists in the calendar, from year 1 as Python's dates.
fn valid_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    let shape = bytes.len() == 10
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    let number = |range: std::ops::Range<usize>| text[range].parse::<u32>().unwrap_or(0);
    shape
        && number(0..4) >= 1
        && chrono::NaiveDate::from_ymd_opt(number(0..4) as i32, number(5..7), number(8..10)).is_some()
}

/// A language code as the corpus takes it: two or three small letters (ISO 639).
fn valid_lang(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|lang| (2..=3).contains(&lang.len()) && lang.bytes().all(|byte| byte.is_ascii_lowercase()))
}

fn chunks<'a>(item: &'a Value, key: &str) -> Vec<&'a str> {
    item.get(key)
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// A corpus edit that does not hold, said loudly; `require_lang` for the own corpus, whose pages
/// all carry their language.
pub fn validate(evaldata: &Value, require_lang: bool) -> Result<(), String> {
    let Some(items) = evaldata.as_object().filter(|items| !items.is_empty()) else {
        return Err("unrecognized corpus format: expected a non-empty dict of annotations".to_owned());
    };
    for (url, item) in items {
        if item.get("file").and_then(Value::as_str).is_none_or(str::is_empty) {
            return Err(format!("{url}: missing or empty 'file'"));
        }
        let lang = item.get("lang");
        if (lang.is_some() || require_lang) && !valid_lang(lang) {
            let found = lang.map_or_else(|| "None".to_owned(), Value::to_string);
            return Err(format!("{url}: 'lang' must be an ISO 639 code such as 'de', found {found}"));
        }
        for key in ["with", "without"] {
            let Some(list) = item.get(key).and_then(Value::as_array) else {
                return Err(format!("{url}: '{key}' must be a list of non-empty strings"));
            };
            let texts: Vec<&str> = list.iter().filter_map(Value::as_str).collect();
            if texts.len() != list.len()
                || texts.iter().any(|text| text.trim_matches(trafilatura::utils::py_isspace).is_empty())
            {
                return Err(format!("{url}: '{key}' must be a list of non-empty strings"));
            }
            // a chunk the output never holds (a soft hyphen, a decomposed accent) never matches
            if let Some(bad) = texts.iter().find(|text| canonical(text) != **text) {
                return Err(format!("{url}: '{key}' chunk {bad:?} is not in extract() output form"));
            }
            if !(1..=MAX_CHUNKS).contains(&texts.len()) {
                return Err(format!("{url}: '{key}' must hold 1 to {MAX_CHUNKS} chunks, found {}", texts.len()));
            }
            let distinct: std::collections::HashSet<String> = texts.iter().map(|text| norm(text)).collect();
            if distinct.len() != texts.len() {
                return Err(format!("{url}: duplicate entry in '{key}'"));
            }
        }
        // a 'without' chunk inside a 'with' chunk can never be a true negative
        let withs: Vec<String> = chunks(item, "with").into_iter().map(norm).collect();
        for without in chunks(item, "without").into_iter().map(norm) {
            if withs.iter().any(|with| with.contains(&without)) {
                let shown: String = without.chars().take(50).collect();
                return Err(format!("{url}: '{shown}' in 'without' also occurs inside 'with'"));
            }
        }
        for key in ["title", "author", "tags", "categories"] {
            let values = match item.get(key) {
                Some(Value::Array(values)) => values.iter().collect(),
                Some(value) => vec![value],
                None => Vec::new(),
            };
            if let Some(bad) = values.iter().filter_map(|value| value.as_str()).find(|text| canonical(text) != *text) {
                return Err(format!("{url}: '{key}' {bad:?} is not in extract() output form"));
            }
        }
        if let Some(gold) = item.get("date").filter(|gold| !falsy(gold))
            && !gold.as_str().is_some_and(valid_date)
        {
            return Err(format!("{url}: 'date' {gold} is not a valid YYYY-MM-DD date"));
        }
    }
    Ok(())
}

/// A corpus file under `here/cache`, else `here/eval`.
pub fn resolve(here: &Path, filename: &str) -> Option<PathBuf> {
    ["cache", "eval"].iter().map(|subdir| here.join(subdir).join(filename)).find(|path| path.is_file())
}

pub fn read_document(here: &Path, filename: &str) -> Option<Vec<u8>> {
    read(&resolve(here, filename)?).ok()
}

/// A corpus file, gunzipped if its name ends in `.gz`.
fn read(path: &Path) -> std::io::Result<Vec<u8>> {
    let bytes = std::fs::read(path)?;
    if !path.to_string_lossy().ends_with(".gz") {
        return Ok(bytes);
    }
    let mut data = Vec::new();
    flate2::read::MultiGzDecoder::new(bytes.as_slice()).read_to_end(&mut data)?;
    Ok(data)
}

/// Each document of the corpus read once, by URL in order: the copy found (its path under
/// `here`) and its bytes.
pub fn read_corpus(here: &Path, evaldata: &Map<String, Value>) -> Result<BTreeMap<String, (String, Vec<u8>)>, String> {
    let mut docs = BTreeMap::new();
    for (url, item) in evaldata {
        let file = item.get("file").and_then(Value::as_str).unwrap_or_default();
        let Some(path) = resolve(here, file) else { return Err(format!("{url}: HTML file not found: {file}")) };
        let relative = path.strip_prefix(here).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        let bytes = read(&path).map_err(|error| format!("{url}: {error}"))?;
        docs.insert(url.clone(), (relative, bytes));
    }
    Ok(docs)
}

/// True and false positives, false and true negatives of a result, by substrings of the output in
/// canonical form with its whitespace normalized; no result misses everything.
pub fn count_item(item: &Value, result: Option<&str>) -> (usize, usize, usize, usize) {
    let (withs, withouts) = (chunks(item, "with"), chunks(item, "without"));
    let (tp, fp) = match result {
        Some(result) => {
            let result = norm(&canonical(result));
            (
                withs.iter().filter(|with| result.contains(&norm(with))).count(),
                withouts.iter().filter(|without| result.contains(&norm(without))).count(),
            )
        }
        None => (0, 0),
    };
    (tp, fp, withs.len() - tp, withouts.len() - fp)
}

/// The first failure of a runner only: the failure costs recall anyway, this names it.
pub fn report_first_error(reported: &mut Vec<String>, name: &str, label: &str, error: &str) {
    if !reported.iter().any(|line| line.starts_with(&format!("{name}: "))) {
        let line = format!("{name}: {label}: panic: {error}");
        println!("{line}");
        reported.push(line);
    }
}

fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
        .unwrap_or_default()
}

/// Run an extraction and score it; a failure (a panic) misses everything, as a library failing
/// in production would.
pub fn run_and_count(
    extraction: impl FnOnce(&[u8]) -> Option<String>,
    htmlbinary: &[u8],
    item: &Value,
) -> (Option<String>, (usize, usize, usize, usize), Option<String>) {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| extraction(htmlbinary))) {
        Ok(result) => {
            let counts = count_item(item, result.as_deref());
            (result, counts, None)
        }
        Err(panic) => (None, count_item(item, None), Some(panic_message(panic.as_ref()))),
    }
}

/// Counts of true and false positives and negatives, and their scores.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ConfusionMatrix {
    pub tp: usize,
    pub fp: usize,
    pub fn_: usize,
    pub tn: usize,
}

impl ConfusionMatrix {
    pub fn add(&mut self, (tp, fp, fn_, tn): (usize, usize, usize, usize)) {
        self.tp += tp;
        self.fp += fp;
        self.fn_ += fn_;
        self.tn += tn;
    }

    pub fn f1(&self) -> f64 {
        let denominator = 2 * self.tp + self.fp + self.fn_;
        if denominator == 0 { 0.0 } else { 2.0 * self.tp as f64 / denominator as f64 }
    }

    /// Precision, recall, accuracy and F1, each 0 when it has nothing to divide by.
    pub fn scores(&self) -> (f64, f64, f64, f64) {
        let ratio = |part: usize, whole: usize| if whole == 0 { 0.0 } else { part as f64 / whole as f64 };
        let total = self.tp + self.tn + self.fp + self.fn_;
        (
            ratio(self.tp, self.tp + self.fp),
            ratio(self.tp, self.tp + self.fn_),
            ratio(self.tp + self.tn, total),
            self.f1(),
        )
    }
}

/// A number at the floors' grain (four decimals).
pub fn round4(value: f64) -> f64 {
    format!("{value:.4}").parse().unwrap_or(value)
}

pub fn measured_f1(matrix: &ConfusionMatrix) -> f64 {
    round4(matrix.f1())
}

/// Below the floor by more than measurement noise.
pub fn regressed(value: f64, floor: f64) -> bool {
    value < floor - EPSILON
}

pub fn load_baseline(path: &Path) -> std::io::Result<Map<String, Value>> {
    let text = std::fs::read_to_string(path)?;
    serde_json::from_str(&text).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

/// Written whole or not at all, so an interrupted update cannot cut the pins.
pub fn save_baseline(baseline: &Map<String, Value>, path: &Path) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, format!("{}\n", serde_json::to_string_pretty(baseline).unwrap()))?;
    std::fs::rename(tmp, path)
}

/// A digest of the annotations and of every document read, so that a changed test page trips
/// the gate too.
pub fn corpus_sha(here: &Path, docs: &BTreeMap<String, (String, Vec<u8>)>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(std::fs::read(here.join("evaldata.json")).unwrap_or_default());
    for (relative, bytes) in docs.values() {
        hasher.update(relative.as_bytes());
        hasher.update(bytes);
    }
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The corpus's fingerprint: the digest says "this corpus", the counts make a shrink visible.
pub fn corpus_pins(
    here: &Path,
    evaldata: &Map<String, Value>,
    docs: &BTreeMap<String, (String, Vec<u8>)>,
) -> Map<String, Value> {
    let total = |key: &str| evaldata.values().map(|item| chunks(item, key).len()).sum::<usize>();
    let mut pins = Map::new();
    pins.insert("evaldata_sha".to_owned(), Value::from(corpus_sha(here, docs)));
    pins.insert("entries".to_owned(), Value::from(evaldata.len()));
    pins.insert("chunks".to_owned(), Value::from(vec![total("with"), total("without")]));
    pins
}

/// Each runner's counts.
pub type Matrices = Vec<(&'static str, ConfusionMatrix)>;

fn empty_matrices() -> Matrices {
    RUNNERS.iter().map(|name| (*name, ConfusionMatrix::default())).collect()
}

/// The report group of each URL: its language, or "other" for a language with fewer than
/// `min_pages` pages, too few for a stable F1.
pub fn language_groups(evaldata: &Map<String, Value>, min_pages: usize) -> BTreeMap<String, String> {
    let lang = |item: &Value| item["lang"].as_str().unwrap_or_default().to_owned();
    let mut pages: BTreeMap<String, usize> = BTreeMap::new();
    for item in evaldata.values() {
        *pages.entry(lang(item)).or_default() += 1;
    }
    evaldata
        .iter()
        .map(|(url, item)| {
            let lang = lang(item);
            let group = if pages[&lang] >= min_pages { lang } else { "other".to_owned() };
            (url.clone(), group)
        })
        .collect()
}

/// Each runner's counts over the corpus, and over each language group.
pub fn score(
    evaldata: &Map<String, Value>,
    docs: &BTreeMap<String, (String, Vec<u8>)>,
) -> (Matrices, BTreeMap<String, Matrices>) {
    let mut matrices = empty_matrices();
    let mut by_lang: BTreeMap<String, Matrices> = BTreeMap::new();
    let groups = language_groups(evaldata, MIN_LANG_PAGES);
    let mut reported = Vec::new();
    for (url, item) in evaldata {
        let (relative, htmlbinary) = &docs[url];
        let group = by_lang.entry(groups[url].clone()).or_insert_with(empty_matrices);
        for ((name, matrix), (_, group_matrix)) in matrices.iter_mut().zip(group.iter_mut()) {
            let (_, counts, error) = run_and_count(|html| run_runner(name, html), htmlbinary, item);
            if let Some(error) = error {
                report_first_error(&mut reported, name, relative, &error);
            }
            matrix.add(counts);
            group_matrix.add(counts);
        }
    }
    (matrices, by_lang)
}

/// One line per language group, the largest first and "other" last.
pub fn language_report(
    evaldata: &Map<String, Value>,
    by_lang: &BTreeMap<String, Matrices>,
    min_pages: usize,
) -> Vec<String> {
    let mut pages: BTreeMap<String, usize> = BTreeMap::new();
    for group in language_groups(evaldata, min_pages).into_values() {
        *pages.entry(group).or_default() += 1;
    }
    let count = |lang: &str| pages.get(lang).copied().unwrap_or_default();
    let mut order: Vec<&String> = by_lang.keys().collect();
    order.sort_by_key(|lang| (*lang == "other", std::cmp::Reverse(count(lang)), (*lang).clone()));
    let mut lines = vec![format!("per language, report only ({}):", RUNNERS.join(" / "))];
    for lang in order {
        let f1s: Vec<String> = by_lang[lang].iter().map(|(_, matrix)| format!("{:.4}", measured_f1(matrix))).collect();
        lines.push(format!("{lang:>9}: {} ({} pages)", f1s.join(" / "), count(lang)));
    }
    lines
}

/// A value in comparable form: canonical, small letters and single spaces, authors and lists as
/// sorted items.
pub fn meta_values(field: &str, value: &Value) -> Vec<String> {
    let texts: Vec<String> = match value {
        Value::Null => return Vec::new(),
        Value::String(text) if text.is_empty() => return Vec::new(),
        Value::Array(items) if items.is_empty() => return Vec::new(),
        Value::String(text) => vec![text.clone()],
        Value::Array(items) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        other => vec![other.to_string()],
    };
    let texts = if field == "author" {
        let joined = if value.is_array() { texts.join("; ") } else { texts.concat() };
        trafilatura::json_metadata::AUTHOR_SPLIT.split(&joined).into_iter().map(str::to_owned).collect()
    } else {
        texts
    };
    let mut values: Vec<String> = texts
        .iter()
        .map(|text| caseless::default_case_fold_str(&norm(&canonical(text))))
        .filter(|text| !text.is_empty())
        .collect();
    values.sort();
    values
}

/// A document's metadata field as a value.
fn metadata_field(document: &trafilatura::settings::Document, field: &str) -> Value {
    match field {
        "title" => document.title.clone().map_or(Value::Null, Value::from),
        "author" => document.author.clone().map_or(Value::Null, Value::from),
        "date" => document.date.clone().map_or(Value::Null, Value::from),
        "tags" => Value::from(document.tags.clone()),
        "categories" => Value::from(document.categories.clone()),
        _ => Value::Null,
    }
}

/// The metadata of a document as the gate reads it.
pub fn page_metadata(htmlbinary: &[u8], url: &str) -> Option<trafilatura::settings::Document> {
    Some(extract_metadata(
        htmlbinary,
        &MetadataOptions { default_url: Some(url.to_owned()), ..MetadataOptions::default() },
    ))
}

/// The share of the annotated values matched, by metadata field.
pub fn meta_scores(
    evaldata: &Map<String, Value>,
    docs: &BTreeMap<String, (String, Vec<u8>)>,
) -> Vec<(&'static str, f64)> {
    meta_scores_with(evaldata, docs, &page_metadata, &mut Vec::new())
}

/// `meta_scores` with the metadata from `metadata`, its first failure in `reported`.
pub fn meta_scores_with(
    evaldata: &Map<String, Value>,
    docs: &BTreeMap<String, (String, Vec<u8>)>,
    metadata: &dyn Fn(&[u8], &str) -> Option<trafilatura::settings::Document>,
    reported: &mut Vec<String>,
) -> Vec<(&'static str, f64)> {
    let mut hits = [0usize; 5];
    let mut totals = [0usize; 5];
    for (url, item) in evaldata {
        let gold: Vec<Vec<String>> =
            META_FIELDS.iter().map(|field| meta_values(field, item.get(*field).unwrap_or(&Value::Null))).collect();
        if gold.iter().all(Vec::is_empty) {
            continue;
        }
        let (relative, htmlbinary) = &docs[url];
        let document = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| metadata(htmlbinary, url))) {
            Ok(document) => document,
            Err(panic) => {
                report_first_error(reported, "metadata", relative, &panic_message(panic.as_ref()));
                None
            }
        };
        for (index, expected) in gold.iter().enumerate() {
            if expected.is_empty() {
                continue;
            }
            totals[index] += 1;
            let found = document.as_ref().map_or_else(Vec::new, |document| {
                meta_values(META_FIELDS[index], &metadata_field(document, META_FIELDS[index]))
            });
            if *expected == found {
                hits[index] += 1;
            }
        }
    }
    META_FIELDS
        .iter()
        .enumerate()
        .map(|(index, field)| (*field, round4(hits[index] as f64 / totals[index].max(1) as f64)))
        .collect()
}

fn floors_value(measured: &[(&str, f64)]) -> Value {
    Value::Object(measured.iter().map(|(name, value)| ((*name).to_owned(), Value::from(*value))).collect())
}

/// Rewrite the metadata floors unless that lowers one; the exit code.
pub fn repin_meta(measured: &[(&str, f64)], allow_regression: bool, path: &Path) -> i32 {
    let floors = if path.exists() {
        load_baseline(path).ok().and_then(|baseline| baseline.get("floors").cloned())
    } else {
        None
    };
    let floors = floors.and_then(|floors| floors.as_object().cloned()).unwrap_or_default();
    let drops: Vec<String> = measured
        .iter()
        .filter_map(|(name, value)| {
            let floor = floors.get(*name)?.as_f64()?;
            regressed(*value, floor).then(|| format!("meta {name}: {value:.4} vs floor {floor:.4}"))
        })
        .collect();
    if !drops.is_empty() && !allow_regression {
        println!("refusing to lower a metadata floor:\n{}", drops.join("\n"));
        return 1;
    }
    let mut baseline = Map::new();
    baseline.insert("floors".to_owned(), floors_value(measured));
    save_baseline(&baseline, path).expect("the metadata baseline written");
    println!("re-pinned metadata floors={measured:?}");
    0
}

/// Rewrite the corpus pins and, unless that lowers a floor, the floors; the exit code.
pub fn repin(
    baseline: &mut Map<String, Value>,
    matrices: &[(&str, ConfusionMatrix)],
    pins: &Map<String, Value>,
    allow_regression: bool,
    path: &Path,
) -> i32 {
    let measured: Vec<(&str, f64)> = matrices.iter().map(|(name, matrix)| (*name, measured_f1(matrix))).collect();
    let floors = baseline.get("floors").and_then(Value::as_object).cloned().unwrap_or_default();
    let drops: Vec<String> = measured
        .iter()
        .filter_map(|(name, f1)| {
            let floor = floors.get(*name)?.as_f64()?;
            regressed(*f1, floor).then(|| format!("{name}: F1={f1:.4} vs floor {floor:.4} ({:+.4})", f1 - floor))
        })
        .collect();
    for (key, value) in pins {
        baseline.insert(key.clone(), value.clone());
    }
    if drops.is_empty() || allow_regression {
        baseline.insert("floors".to_owned(), floors_value(&measured));
    }
    save_baseline(baseline, path).expect("the baseline written");
    if !drops.is_empty() && !allow_regression {
        println!("re-pinned the corpus only — refusing to lower the floor:\n{}", drops.join("\n"));
        return 1;
    }
    println!("re-pinned floors={measured:?} sha={}", pins["evaldata_sha"]);
    0
}

/// The gate: the corpus checked against its pins, the runners and the metadata scored against
/// their floors (or, with `update`, the pins and floors rewritten); the exit code and the
/// failure that stopped it before scoring, if any.
pub fn gate(here: &Path, update: bool, allow_regression: bool) -> Result<i32, String> {
    let evaldata = load_evaldata(here).map_err(|error| error.to_string())?;
    validate(&Value::Object(evaldata.clone()), true)?;
    let baseline_path = here.join(BASELINE_FILE);
    let meta_path = here.join(META_BASELINE_FILE);
    let mut baseline = load_baseline(&baseline_path).map_err(|error| error.to_string())?;
    let docs = read_corpus(here, &evaldata)?;
    let pins = corpus_pins(here, &evaldata, &docs);
    let meta_floors = load_baseline(&meta_path)
        .ok()
        .and_then(|meta| meta.get("floors").and_then(Value::as_object).cloned())
        .unwrap_or_default();
    if !update {
        if pins.iter().any(|(key, value)| baseline.get(key) != Some(value)) {
            return Err("corpus changed (annotations or HTML): re-measure and re-pin".to_owned());
        }
        let floors = baseline.get("floors").and_then(Value::as_object).cloned().unwrap_or_default();
        if floors.keys().map(String::as_str).collect::<std::collections::BTreeSet<_>>() != RUNNERS.into_iter().collect()
        {
            return Err("runners and pinned floors disagree: re-pin".to_owned());
        }
        if meta_floors.keys().map(String::as_str).collect::<std::collections::BTreeSet<_>>()
            != META_FIELDS.into_iter().collect()
        {
            return Err("metadata fields and pinned floors disagree: re-pin".to_owned());
        }
    }
    let (matrices, by_lang) = score(&evaldata, &docs);
    let meta = meta_scores(&evaldata, &docs);
    if update {
        let code = repin(&mut baseline, &matrices, &pins, allow_regression, &baseline_path);
        return Ok(code | repin_meta(&meta, allow_regression, &meta_path));
    }
    let mut regression = false;
    let floors = baseline["floors"].as_object().cloned().unwrap_or_default();
    for (name, matrix) in &matrices {
        let (f1, floor) = (measured_f1(matrix), floors[*name].as_f64().unwrap_or(1.0));
        regression |= regressed(f1, floor);
        println!("{name:>9}: F1={f1:.4} (floor {floor:.4})");
    }
    for (field, value) in &meta {
        let floor = meta_floors[*field].as_f64().unwrap_or(1.0);
        regression |= regressed(*value, floor);
        println!("{field:>10}: {value:.4} (floor {floor:.4})");
    }
    println!("{}", language_report(&evaldata, &by_lang, MIN_LANG_PAGES).join("\n"));
    Ok(i32::from(regression))
}
