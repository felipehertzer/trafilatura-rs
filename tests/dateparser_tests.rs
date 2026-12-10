//! dateparser with htmldate's settings against dateparser 1.5.1: date strings in every locale it
//! knows (month and weekday names in common forms, numeric dates, time zones, parts of the day),
//! each with the date and time Python's dateparser gives (or none); and the strings the fork's
//! htmldate handed to dateparser on real news pages.

use std::io::Read;

fn cases(name: &str) -> Vec<(String, Option<String>)> {
    let compressed = std::fs::read(format!("{}/tests/data/dateparser/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mut text = String::new();
    ruzstd::decoding::StreamingDecoder::new(&compressed[..]).unwrap().read_to_string(&mut text).unwrap();
    text.lines()
        .map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            let expected = row["expected"].as_str().map(|date| date.split('.').next().unwrap_or(date).to_owned());
            (row["text"].as_str().unwrap().to_owned(), expected)
        })
        .collect()
}

fn check(name: &str) {
    let cases = cases(name);
    let differ: Vec<String> = cases
        .iter()
        .filter_map(|(text, expected)| {
            let found = trafilatura::dateparser::parse(text).map(|date| date.format("%Y-%m-%dT%H:%M:%S").to_string());
            (found != *expected).then(|| format!("{text:?}: python {expected:?}, rust {found:?}"))
        })
        .collect();
    assert!(
        differ.is_empty(),
        "{} of {} differ:\n{}",
        differ.len(),
        cases.len(),
        differ.iter().take(20).cloned().collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn synthetic_strings_in_every_locale() {
    check("synthetic.jsonl.zst");
}

#[test]
fn strings_htmldate_sent_on_corpus_pages() {
    // the strings the fork's htmldate handed to dateparser on 20,466 real news pages
    check("corpus.jsonl.zst");
}
