//! The fork's tests/eval_common_tests.py: the shared scoring of the evaluation
//! (`common::eval`).
//!
//! Python-only mechanics and what stands for them here: a list given as the corpus (not a dict) and
//! a result that is no string (`123`): JSON values of the wrong kind, and no result; an exception
//! raised by a runner: a panic.

mod common;

use std::io::Write;

use common::eval::{
    ConfusionMatrix, HERE, MAX_CHUNKS, count_item, load_evaldata, norm, read_corpus, read_document, resolve,
    run_and_count, validate,
};
use serde_json::{Value, json};

fn assert_close(left: f64, right: f64) {
    assert!((left - right).abs() < 1e-12, "{left} vs {right}");
}

/// A well-formed item, `changes` set on it.
fn item(changes: Value) -> Value {
    let mut item = json!({"file": "a.html", "with": ["x"], "without": ["y"]});
    for (key, value) in changes.as_object().unwrap() {
        item[key] = value.clone();
    }
    item
}

/// A directory of its own, removed afterwards.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let path = std::env::temp_dir().join(format!("trafilatura-rs-eval-{}-{name}", std::process::id()));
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
fn test_real_corpus_is_well_formed() {
    // a malformed edit of evaldata.json fails the default suite, not only the gate
    let evaldata = load_evaldata(std::path::Path::new(HERE)).unwrap();
    validate(&Value::Object(evaldata), true).unwrap();
}

#[test]
fn test_eval_dir_holds_only_annotated_gz_pages() {
    // a page added as plain .html, or left without annotation, would escape the checks
    let evaldata = load_evaldata(std::path::Path::new(HERE)).unwrap();
    let files: std::collections::HashSet<&str> = evaldata.values().filter_map(|item| item["file"].as_str()).collect();
    let stray: Vec<String> = std::fs::read_dir(std::path::Path::new(HERE).join("eval"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| !name.ends_with(".html.gz") || !files.contains(name.as_str()))
        .collect();
    assert!(stray.is_empty(), "{stray:?}");
}

#[test]
fn test_validate_rejects_empty_or_non_dict_corpus() {
    assert!(validate(&json!({}), false).is_err());
    assert!(validate(&json!([item(json!({}))]), false).is_err());
}

#[test]
fn test_load_evaldata_reports_a_missing_file_as_such() {
    // a mistyped path is not read as a directory holding evaldata.json
    let missing = std::env::temp_dir().join(format!("trafilatura-rs-eval-{}-typo.json", std::process::id()));
    assert_eq!(load_evaldata(&missing).unwrap_err().kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn test_validate_accepts_well_formed_corpus() {
    validate(&json!({"url": item(json!({}))}), false).unwrap();
    validate(&json!({"url": item(json!({"date": "2022-11-29"}))}), false).unwrap();
    // zero-width joiner kept
    validate(&json!({"url": item(json!({"with": ["\u{915}\u{94d}\u{200d}\u{937}"]}))}), false).unwrap();
}

#[test]
fn test_validate_rejects_missing_file() {
    assert!(validate(&json!({"url": {"file": "", "with": [], "without": []}}), false).is_err());
}

#[test]
fn test_validate_rejects_malformed_item() {
    let over: Vec<String> = (0..=MAX_CHUNKS).map(|n| n.to_string()).collect();
    for item in [
        item(json!({"with": [null]})),                                // non-string chunk
        json!({"file": "a.html", "with": ["x"]}),                     // missing 'without'
        item(json!({"with": "x"})),                                   // string instead of list
        item(json!({"with": [" "]})),                                 // blank chunk always matches
        item(json!({"with": []})),                                    // nothing to score
        item(json!({"with": over})),                                  // over the annotation bound
        item(json!({"with": ["x", " x "]})),                          // duplicate double-counts
        item(json!({"with": ["hello world"], "without": ["world"]})), // unsatisfiable
        item(json!({"with": ["soft\u{ad}hyphen"]})),                  // format character never in output
        item(json!({"with": ["cafe\u{301}"]})),                       // not NFC
        item(json!({"with": ["icon\u{e001}glyph"]})),                 // private-use character never in output
        item(json!({"title": "soft\u{ad}hyphen"})),                   // title never matched
        item(json!({"author": ["A", "cafe\u{301}"]})),                // author list not NFC
        item(json!({"tags": ["Klima\u{ad}wandel"]})),                 // tag never matched
        item(json!({"categories": ["cafe\u{301}"]})),                 // category not NFC
        item(json!({"date": "2022-29-11"})),                          // month out of range
        item(json!({"date": "2022-11-1"})),                           // not zero-padded
        item(json!({"date": "2022-01.26"})),                          // wrong separator
        item(json!({"lang": "de-DE"})),                               // region subtag
        item(json!({"lang": "DE"})),                                  // upper case
        item(json!({"lang": ""})),                                    // empty
    ] {
        assert!(validate(&json!({"url": item}), false).is_err(), "{item}");
    }
}

#[test]
fn test_validate_requires_lang_on_request() {
    // external annotation files may omit it
    validate(&json!({"url": item(json!({}))}), false).unwrap();
    assert!(validate(&json!({"url": item(json!({}))}), true).unwrap_err().contains("lang"));
    validate(&json!({"url": item(json!({"lang": "pap"}))}), true).unwrap();
}

#[test]
fn test_validate_names_the_invisible_character() {
    let error = validate(&json!({"url": item(json!({"with": ["x", "soft\u{ad}hyphen"]}))}), false).unwrap_err();
    assert!(error.contains(r"soft\u{ad}hyphen"), "{error}");
}

#[test]
fn test_norm_collapses_whitespace() {
    assert_eq!(norm("hello   world\n\n"), "hello world");
}

#[test]
fn test_count_item_matches_both_sides() {
    let item = json!({"with": ["hello world", "second chunk"], "without": ["boiler plate"]});
    assert_eq!(count_item(&item, Some("hello world text second chunk here")), (2, 0, 0, 1));
}

#[test]
fn test_count_item_whitespace_normalized() {
    let item = json!({"with": ["hello   world"], "without": []});
    assert_eq!(count_item(&item, Some("prefix hello world suffix")), (1, 0, 0, 0));
}

#[test]
fn test_count_item_canonicalizes_output() {
    let item = json!({"with": ["Klimawandel", "caf\u{e9}"], "without": []});
    assert_eq!(count_item(&item, Some("Klima\u{ad}wandel cafe\u{301}")), (2, 0, 0, 0));
}

#[test]
fn test_read_corpus_rejects_unresolvable_file() {
    let evaldata = json!({"url": {"file": "does-not-exist.html"}});
    assert!(read_corpus(&std::env::temp_dir(), evaldata.as_object().unwrap()).is_err());
}

#[test]
fn test_resolve_prefers_cache_over_eval() {
    // the corpus digest and every document read depend on this order
    let here = std::env::temp_dir().join(format!("trafilatura-rs-eval-{}-resolve", std::process::id()));
    for subdir in ["cache", "eval"] {
        std::fs::create_dir_all(here.join(subdir)).unwrap();
        std::fs::write(here.join(subdir).join("a.html"), format!("<html>{subdir}</html>")).unwrap();
    }
    assert_eq!(resolve(&here, "a.html"), Some(here.join("cache").join("a.html")));
    assert_eq!(read_document(&here, "a.html").unwrap(), b"<html>cache</html>");
    assert!(resolve(&here, "missing.html").is_none());
    assert!(read_document(&here, "missing.html").is_none());
    let _ = std::fs::remove_dir_all(&here);
}

#[test]
fn test_read_gunzips_gz_files() {
    let dir = TempDir::new("gz");
    std::fs::create_dir_all(dir.0.join("eval")).unwrap();
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(b"<html>a</html>").unwrap();
    std::fs::write(dir.0.join("eval").join("a.html.gz"), encoder.finish().unwrap()).unwrap();
    assert_eq!(read_document(&dir.0, "a.html.gz").unwrap(), b"<html>a</html>");
    let evaldata = json!({"url": {"file": "a.html.gz"}});
    let docs = read_corpus(&dir.0, evaldata.as_object().unwrap()).unwrap();
    assert_eq!(docs["url"], ("eval/a.html.gz".to_owned(), b"<html>a</html>".to_vec()));
}

#[test]
fn test_count_item_counts_a_false_positive() {
    let item = json!({"with": ["hello world"], "without": ["boiler plate", "imprint"]});
    assert_eq!(count_item(&item, Some("hello world and boiler plate")), (1, 1, 0, 1));
}

#[test]
fn test_count_item_none_result_counts_as_full_miss() {
    let item = json!({"with": ["a", "b"], "without": ["c"]});
    assert_eq!(count_item(&item, None), (0, 0, 2, 1));
}

#[test]
fn test_count_item_non_string_result_counts_as_full_miss() {
    // a result that is no text is no result
    let item = json!({"with": ["a", "b"], "without": ["c"]});
    assert_eq!(count_item(&item, None), (0, 0, 2, 1));
}

#[test]
fn test_confusion_matrix_add_accumulates() {
    let mut matrix = ConfusionMatrix::default();
    matrix.add((2, 1, 0, 3));
    matrix.add((1, 0, 1, 2));
    assert_eq!((matrix.tp, matrix.fp, matrix.fn_, matrix.tn), (3, 1, 1, 5));
}

#[test]
fn test_confusion_matrix_f1_matches_hand_computation() {
    let mut matrix = ConfusionMatrix::default();
    matrix.add((1, 0, 1, 2));
    assert_close(matrix.f1(), 2.0 / 3.0);
}

#[test]
fn test_confusion_matrix_f1_guarded_on_empty() {
    assert_eq!(ConfusionMatrix::default().f1(), 0.0);
}

#[test]
fn test_confusion_matrix_scores_zero_on_empty() {
    assert_eq!(ConfusionMatrix::default().scores(), (0.0, 0.0, 0.0, 0.0));
}

#[test]
fn test_confusion_matrix_scores_order_matches_hand_computation() {
    // counts without symmetry, so that no two scores coincide
    let mut matrix = ConfusionMatrix::default();
    matrix.add((6, 2, 3, 8));
    let (precision, recall, accuracy, f1) = matrix.scores();
    assert_close(precision, 6.0 / 8.0);
    assert_close(recall, 6.0 / 9.0);
    assert_close(accuracy, 14.0 / 19.0);
    assert_close(f1, 12.0 / 17.0);
    assert_eq!(common::eval::METRICS, ["precision", "recall", "accuracy", "f1"]);
}

#[test]
fn test_run_and_count_scores_a_successful_run() {
    let item = json!({"with": ["hello world"], "without": ["boiler plate"]});
    let (result, counts, error) = run_and_count(|_| Some("hello world here".to_owned()), b"", &item);
    assert_eq!(result.as_deref(), Some("hello world here"));
    assert_eq!(counts, (1, 0, 0, 1));
    assert!(error.is_none());
}

#[test]
fn test_run_and_count_treats_a_crash_as_a_full_miss() {
    let item = json!({"with": ["a", "b"], "without": ["c"]});
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let (result, counts, error) = run_and_count(|_| panic!("synthetic failure"), b"", &item);
    std::panic::set_hook(previous);
    assert!(result.is_none());
    assert_eq!(counts, (0, 0, 2, 1));
    assert_eq!(error.as_deref(), Some("synthetic failure"));
}
