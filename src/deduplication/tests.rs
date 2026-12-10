use super::*;

#[test]
fn fingerprints_match_the_forks() {
    let many: Vec<String> = (0..40).map(|i| format!("word{i} longerword{i}")).collect();
    for (text, fingerprint) in [
        ("The council met on Tuesday and voted on the new school plan.", "fREkpJwXuIUCaZxv"),
        ("<p>The council <b>met</b> on Tuesday, and voted on the new school plan!</p>", "fREkpJwXuIUCaZxv"),
        ("北京时间今天上午，国务院召开常务会议。会议决定，加快推进项目建设。", "L_vSAjyVt2XHl7UP"),
        ("नमस्ते दुनिया यह एक परीक्षण है", "gL29tC__9t64mnpZ"),
        ("", "uOHdo6wKo4IK0pkL"),
        ("a b c", "QoKFhXSWh4otmyLM"),
        (&many.join(" "), "trdoSxkNgZ2qER2T"),
    ] {
        assert_eq!(hash_filename(text), fingerprint, "{text}");
    }
}

#[test]
fn similarity_ratios_match_difflib() {
    let long_b = format!("{}{}", "a".repeat(240), "b".repeat(10));
    for (a, b, ratio) in [
        ("example", "example", 1.0),
        ("test", "toast", 0.666_667),
        ("w3", "example", 0.0),
        ("abc", "xyz", 0.0),
        ("", "a", 0.0),
        ("blogspot", "wordpress", 0.235_294),
        ("de", "example", 0.222_222),
        ("a".repeat(250).as_str(), long_b.as_str(), 0.96),
    ] {
        assert!((similarity_ratio(a, b) - ratio).abs() < 1e-6, "{a:.10} {b:.10}: {}", similarity_ratio(a, b));
    }
    assert!(is_similar_domain("example.org", "example.com"));
    assert!(!is_similar_domain("sitemaps.org", "www.sitemaps.org"));
}
