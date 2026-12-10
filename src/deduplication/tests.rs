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
