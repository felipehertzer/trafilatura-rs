//! The fork's tests/eval_gate_tests.py: the gate's corpus pins and its re-pinning
//! (`common::eval`). As in the fork, the corpus is not run by the default suite: the gate itself
//! is the ignored `eval_gate` test, run with
//! `cargo test --release --test eval_gate_tests -- --ignored eval_gate --exact`, and
//! `eval_gate_update` (`eval_gate_update_allowing_regression`) re-pins the corpus and the floors.
//!
//! Python-only mechanics and what stands for them here: the patched `BASELINE_PATH` and
//! `META_BASELINE_PATH`: the path given; the patched `MIN_LANG_PAGES`: the bound given;
//! `extract_metadata` patched to raise: a metadata function that panics; the exception's class
//! in the report: `panic`.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use common::eval::{
    ConfusionMatrix, HERE, META_FIELDS, RUNNERS, corpus_sha, gate, language_groups, language_report, load_baseline,
    meta_scores, meta_scores_with, meta_values, repin, repin_meta,
};
use serde_json::{Map, Value, json};

fn pins() -> Map<String, Value> {
    json!({"evaldata_sha": "newsha", "entries": 2, "chunks": [4, 4]}).as_object().unwrap().clone()
}

fn docs(entries: &[(&str, &str, &[u8])]) -> BTreeMap<String, (String, Vec<u8>)> {
    entries.iter().map(|(url, path, bytes)| ((*url).to_owned(), ((*path).to_owned(), bytes.to_vec()))).collect()
}

/// A directory of its own, removed afterwards.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let path = std::env::temp_dir().join(format!("trafilatura-rs-gate-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn test_corpus_sha_is_stable_sha256_hex() {
    let docs = docs(&[("url1", "eval/a.html", b"<html>a</html>"), ("url2", "cache/b.html", b"<html>b</html>")]);
    let here = Path::new(HERE);
    assert_eq!(corpus_sha(here, &docs), corpus_sha(here, &docs));
    assert_eq!(corpus_sha(here, &docs).len(), 64);
}

#[test]
fn test_corpus_sha_reacts_to_content_and_path() {
    let here = Path::new(HERE);
    let baseline = corpus_sha(here, &docs(&[("url", "eval/a.html", b"<html>a</html>")]));
    assert_ne!(corpus_sha(here, &docs(&[("url", "eval/a.html", b"<html>b</html>")])), baseline);
    assert_ne!(corpus_sha(here, &docs(&[("url", "cache/a.html", b"<html>a</html>")])), baseline);
}

#[test]
fn test_real_baseline_matches_runners() {
    // the pins shipped cover exactly the runners gated
    let baseline = load_baseline(&Path::new(HERE).join("eval_baseline.json")).unwrap();
    let keys: Vec<&str> = baseline.keys().map(String::as_str).collect();
    assert_eq!(
        keys.iter().copied().collect::<std::collections::BTreeSet<_>>(),
        ["chunks", "entries", "evaldata_sha", "floors"].into()
    );
    let floors: std::collections::BTreeSet<&str> =
        baseline["floors"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(floors, RUNNERS.into_iter().collect());
}

/// Two matrices with different F1, so that a test cannot pass by mixing them up.
fn fake_matrices() -> Vec<(&'static str, ConfusionMatrix)> {
    let (mut fast, mut fallback) = (ConfusionMatrix::default(), ConfusionMatrix::default());
    fast.add((3, 1, 1, 5)); // F1 0.75
    fallback.add((4, 1, 1, 5)); // F1 0.8
    vec![("fast", fast), ("fallback", fallback)]
}

/// A baseline and its file, which `repin` writes.
fn baseline_target(dir: &TempDir, floors: Value) -> (Map<String, Value>, PathBuf) {
    let target = dir.0.join("eval_baseline.json");
    let baseline =
        json!({"floors": floors, "evaldata_sha": "old", "entries": 1, "chunks": [1, 1]}).as_object().unwrap().clone();
    std::fs::write(&target, serde_json::to_string(&baseline).unwrap()).unwrap();
    (baseline, target)
}

fn written(target: &Path) -> Map<String, Value> {
    serde_json::from_str(&std::fs::read_to_string(target).unwrap()).unwrap()
}

#[test]
fn test_repin_rewrites_floors_and_pins() {
    let dir = TempDir::new("rewrite");
    let (mut baseline, target) = baseline_target(&dir, json!({"fast": 0.1, "fallback": 0.2}));
    assert_eq!(repin(&mut baseline, &fake_matrices(), &pins(), false, &target), 0);
    let written = written(&target);
    assert_eq!(written["floors"], json!({"fast": 0.75, "fallback": 0.8}));
    assert_eq!(written["evaldata_sha"], "newsha");
    assert_eq!(written["entries"], 2);
}

#[test]
fn test_repin_idempotent_when_values_unchanged() {
    let dir = TempDir::new("idempotent");
    let (mut baseline, target) = baseline_target(&dir, json!({"fast": 0.75, "fallback": 0.8}));
    assert_eq!(repin(&mut baseline, &fake_matrices(), &pins(), false, &target), 0);
    assert_eq!(written(&target)["floors"], json!({"fast": 0.75, "fallback": 0.8}));
}

#[test]
fn test_repin_tolerates_a_drop_within_epsilon() {
    // measurement noise below EPSILON needs no allowed regression
    let dir = TempDir::new("epsilon");
    let (mut baseline, target) = baseline_target(&dir, json!({"fast": 0.7503, "fallback": 0.8}));
    assert_eq!(repin(&mut baseline, &fake_matrices(), &pins(), false, &target), 0);
    assert_eq!(written(&target)["floors"], json!({"fast": 0.75, "fallback": 0.8}));
}

#[test]
fn test_repin_refuses_to_lower_a_floor_but_still_pins_corpus() {
    // a corpus edit that also lowers the quality does not take the floor down
    let dir = TempDir::new("refuse");
    let (mut baseline, target) = baseline_target(&dir, json!({"fast": 0.9, "fallback": 0.8}));
    assert_eq!(repin(&mut baseline, &fake_matrices(), &pins(), false, &target), 1);
    let written = written(&target);
    assert_eq!(written["floors"], json!({"fast": 0.9, "fallback": 0.8}));
    assert_eq!(written["evaldata_sha"], "newsha");
}

#[test]
fn test_repin_lowers_a_floor_when_regression_allowed() {
    let dir = TempDir::new("allowed");
    let (mut baseline, target) = baseline_target(&dir, json!({"fast": 0.9, "fallback": 0.8}));
    assert_eq!(repin(&mut baseline, &fake_matrices(), &pins(), true, &target), 0);
    assert_eq!(written(&target)["floors"], json!({"fast": 0.75, "fallback": 0.8}));
}

#[test]
fn test_repin_writes_new_runner_floor_only_on_accepted_update() {
    // a runner without a floor gets its first measure written
    let dir = TempDir::new("newrunner");
    let (mut baseline, target) = baseline_target(&dir, json!({"fast": 0.9}));
    assert_eq!(repin(&mut baseline, &fake_matrices(), &pins(), false, &target), 1);
    let mut first = written(&target);
    assert_eq!(first["floors"], json!({"fast": 0.9}));
    assert_eq!(repin(&mut first, &fake_matrices(), &pins(), true, &target), 0);
    assert_eq!(written(&target)["floors"], json!({"fast": 0.75, "fallback": 0.8}));
}

#[test]
fn test_language_report_pools_small_languages() {
    let evaldata = json!({"u1": {"lang": "de"}, "u2": {"lang": "de"}, "u3": {"lang": "fr"}, "u4": {"lang": "pl"}});
    let evaldata = evaldata.as_object().unwrap().clone();
    let groups = language_groups(&evaldata, 2);
    let expected: BTreeMap<String, String> = [("u1", "de"), ("u2", "de"), ("u3", "other"), ("u4", "other")]
        .map(|(url, group)| (url.into(), group.into()))
        .into();
    assert_eq!(groups, expected);
    let by_lang = BTreeMap::from([("other".to_owned(), fake_matrices()), ("de".to_owned(), fake_matrices())]);
    assert_eq!(
        language_report(&evaldata, &by_lang, 2)[1..],
        ["       de: 0.7500 / 0.8000 (2 pages)", "    other: 0.7500 / 0.8000 (2 pages)"]
    );
}

#[test]
fn test_real_meta_baseline_matches_fields() {
    let baseline = load_baseline(&Path::new(HERE).join("eval_meta_baseline.json")).unwrap();
    let floors: std::collections::BTreeSet<&str> =
        baseline["floors"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(floors, META_FIELDS.into_iter().collect());
}

#[test]
fn test_meta_values() {
    for (field, value, expected) in [
        ("title", json!(""), vec![]),
        ("title", Value::Null, vec![]),
        ("title", json!(" A  Title "), vec!["a title"]),
        ("title", json!("Cafe\u{301}"), vec!["caf\u{e9}"]),
        ("author", json!("Jane Doe; John Roe"), vec!["jane doe", "john roe"]),
        ("author", json!("John Roe, Jane Doe"), vec!["jane doe", "john roe"]),
        ("author", json!(["Jane Doe", "John Roe"]), vec!["jane doe", "john roe"]),
        ("author", json!("John Roe and Jane Doe"), vec!["jane doe", "john roe"]),
        ("tags", json!(["b", "A", ""]), vec!["a", "b"]),
        ("date", json!("2020-01-02"), vec!["2020-01-02"]),
    ] {
        assert_eq!(meta_values(field, &value), expected, "{field} {value}");
    }
}

#[test]
fn test_meta_scores_skip_empty_gold() {
    let html: &[u8] =
        b"<html><head><title>Head Line</title><meta name='author' content='Jane Doe'/></head><body/></html>";
    let evaldata = json!({
        "https://example.org/a": {"title": "head line", "author": "", "date": "2020-01-02", "tags": [], "categories": []},
        "https://example.org/b": {"title": "Other", "author": "jane doe", "date": "", "tags": [], "categories": []},
        "https://example.org/c": {"title": "", "author": "", "date": "", "tags": [], "categories": []},
    });
    let evaldata = evaldata.as_object().unwrap().clone();
    let docs: BTreeMap<String, (String, Vec<u8>)> =
        evaldata.keys().map(|url| (url.clone(), ("eval/x.html".to_owned(), html.to_vec()))).collect();
    let scores: BTreeMap<&str, f64> = meta_scores(&evaldata, &docs).into_iter().collect();
    assert_eq!(scores["title"], 0.5);
    assert_eq!(scores["author"], 1.0);
    assert_eq!(scores["date"], 0.0);
}

#[test]
fn test_meta_scores_count_crash_as_miss() {
    let evaldata = json!({"https://example.org/a": {"title": "Head Line", "author": "", "date": "", "tags": [], "categories": []}});
    let evaldata = evaldata.as_object().unwrap().clone();
    let docs =
        docs(&[("https://example.org/a", "eval/x.html", b"<html><head><title>Head Line</title></head><body/></html>")]);
    let mut reported = Vec::new();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let scores = meta_scores_with(&evaldata, &docs, &|_, _| panic!("boom"), &mut reported);
    std::panic::set_hook(previous);
    assert_eq!(scores.iter().find(|(field, _)| *field == "title").unwrap().1, 0.0);
    assert_eq!(reported, ["metadata: eval/x.html: panic: boom"]);
}

#[test]
fn test_repin_meta() {
    let dir = TempDir::new("meta");
    let target = dir.0.join("eval_meta_baseline.json");
    // a first pin, then a rise
    assert_eq!(repin_meta(&[("title", 0.5)], false, &target), 0);
    assert_eq!(repin_meta(&[("title", 0.6)], false, &target), 0);
    // a drop past the noise is refused unless allowed
    assert_eq!(repin_meta(&[("title", 0.5)], false, &target), 1);
    assert_eq!(written(&target)["floors"], json!({"title": 0.6}));
    assert_eq!(repin_meta(&[("title", 0.5)], true, &target), 0);
    assert_eq!(written(&target)["floors"], json!({"title": 0.5}));
}

#[test]
#[ignore = "the corpus gate: cargo test --release --test eval_gate_tests -- --ignored eval_gate --exact"]
fn eval_gate() {
    assert_eq!(gate(Path::new(HERE), false, false), Ok(0));
}

#[test]
#[ignore = "re-pins the corpus and the floors"]
fn eval_gate_update() {
    assert_eq!(gate(Path::new(HERE), true, false), Ok(0));
}

#[test]
#[ignore = "re-pins the corpus and the floors, a lower floor accepted"]
fn eval_gate_update_allowing_regression() {
    assert_eq!(gate(Path::new(HERE), true, true), Ok(0));
}
