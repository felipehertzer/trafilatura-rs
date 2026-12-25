//! Text helpers: spaces, control characters, line filters, image sources and base URLs.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::category::{GeneralCategory, get_general_category};
use unicode_normalization::UnicodeNormalization;

use crate::pattern::Pattern;
use crate::settings::Document;
use crate::tree::{Dom, Node};

/// Elements whose spaces and newlines are kept as they are.
pub const SPACING_PROTECTED: &[&str] = &["code", "pre"];
/// Elements whose text keeps a space at its edges.
/// "ab" is a heading in TEI output.
pub const FORMATTING_PROTECTED: &[&str] = &["ab", "cell", "head", "hi", "item", "p", "quote", "ref", "td"];

/// Zero-width non-joiner and joiner: needed for Persian, Urdu and Indic spelling and emoji
/// sequences, although they print nothing.
fn is_zero_width_joiner(ch: char) -> bool {
    matches!(ch, '\u{200c}' | '\u{200d}')
}

const RELATED_LABEL_SOURCE: &str = r"Related(?: (?:stories|articles|posts|news|content|reading|coverage|links))?[:*]?";

/// A related-stories heading on its own ("Related", "Related news:").
pub static RELATED_LABEL: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled_i(&format!(r"\A\W*{RELATED_LABEL_SOURCE}$")));

/// A line that is only a sharing button, an ad slot or a related-stories heading.
pub static RE_FILTER: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(&format!(
        r"\A\W*(?:Drucken|E-?Mail|Facebook|Flipboard|Google|Instagram|Linkedin|Mail|PDF|Pinterest|Pocket|Print|QQ|Reddit|Twitter|WeChat|WeiBo|Whatsapp|Xing|Mehr zum Thema:?|More on this.{{0,8}}$|Advertisement|Share(?: this(?: article| story| post)?)?|{RELATED_LABEL_SOURCE})$"
    ))
});

/// An image file name: a known extension after a non-space.
static IMAGE_EXTENSION: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled_i(r"\S\.(?:avif|bmp|gif|hei[cf]|jpe?g|png|webp)(?:\b|$)"));

/// Link text above this share of the whole text: a link farm.
pub const LINK_FARM_RATIO: f64 = 0.9;

/// Whether a character prints: not a control, format, surrogate, private-use or unassigned
/// character, nor a line, paragraph or space separator other than the space itself.
pub fn is_printable(ch: char) -> bool {
    if ch == ' ' {
        return true;
    }
    !matches!(
        get_general_category(ch),
        GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::Surrogate
            | GeneralCategory::PrivateUse
            | GeneralCategory::Unassigned
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
            | GeneralCategory::SpaceSeparator
    )
}

/// Whether a character is a space as Python's `str.isspace` sees it: the Unicode spaces and the
/// information separators U+001C to U+001F.
pub fn py_isspace(ch: char) -> bool {
    ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
}

/// Whether `text` is empty or only spaces.
pub fn is_blank(text: &str) -> bool {
    text.chars().all(char::is_whitespace)
}

/// The characters that print, the spaces and the zero-width joiners of `text`.
pub fn remove_control_characters(text: &str) -> String {
    if text.chars().filter(|ch| !ch.is_whitespace()).all(is_printable) {
        return text.to_owned();
    }
    text.chars().filter(|ch| is_printable(*ch) || ch.is_whitespace() || is_zero_width_joiner(*ch)).collect()
}

/// NFC normalization.
pub fn normalize_unicode(text: &str) -> String {
    text.nfc().collect()
}

/// Unicode full case folding: the form two texts take to compare without case ("Straße" and
/// "STRASSE" fold alike).
pub fn casefold(text: &str) -> String {
    caseless::default_case_fold_str(text)
}

/// The words of `text` joined by single spaces.
pub fn trim(text: &str) -> String {
    let mut trimmed = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !trimmed.is_empty() {
            trimmed.push(' ');
        }
        trimmed.push_str(word);
    }
    trimmed
}

/// The lines of `text`, split at any Unicode line break (`\r\n` counting as one).
pub fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if matches!(
            ch,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        ) {
            lines.push(&text[start..index]);
            let mut end = index + ch.len_utf8();
            if ch == '\r' && chars.peek().is_some_and(|(_, next)| *next == '\n') {
                chars.next();
                end += 1;
            }
            start = end;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// One line without the spacing entities and the characters that do not print: its words joined
/// by single spaces unless `preserve_space`, with a space kept at an edge that had one when
/// `trailing_space`. None for a line left empty, or made only of zero-width joiners.
pub fn line_processing(line: &str, preserve_space: bool, trailing_space: bool) -> Option<String> {
    let cleaned =
        remove_control_characters(&line.replace("&#13;", "\r").replace("&#10;", "\n").replace("&nbsp;", "\u{a0}"));
    let mut new_line = Some(cleaned.clone());
    if !preserve_space {
        let trimmed = trim(&cleaned);
        new_line = if trimmed.is_empty() {
            None
        } else if trailing_space {
            let before = if line.chars().next().is_some_and(char::is_whitespace) { " " } else { "" };
            let after = if line.chars().last().is_some_and(char::is_whitespace) { " " } else { "" };
            Some(format!("{before}{trimmed}{after}"))
        } else {
            Some(trimmed)
        };
    }
    match new_line {
        Some(text) if text.chars().any(is_zero_width_joiner) => {
            let visible: String = text.chars().filter(|ch| !is_zero_width_joiner(*ch)).collect();
            if visible.trim().is_empty() { None } else { Some(text) }
        }
        other => other,
    }
}

/// `text` without the characters that do not print, line by line (empty lines dropped), or as
/// one line when `trailing_space`.
pub fn sanitize(text: &str, preserve_space: bool, trailing_space: bool) -> Option<String> {
    if trailing_space {
        return line_processing(text, preserve_space, true);
    }
    let lines: Vec<String> = split_lines(text)
        .into_iter()
        .filter_map(|line| line_processing(line, preserve_space, false))
        .filter(|line| !line.is_empty())
        .collect();
    Some(lines.join("\n").replace('\u{2424}', ""))
}

/// Whether the element's text (its tail when it has no text) is empty, blank, or holds a line
/// that is only a sharing button, an ad slot or a related-stories heading.
pub fn textfilter(dom: &Dom, element: Node) -> bool {
    let text = match dom.text(element) {
        None => dom.tail(element),
        Some(text) => Some(text),
    };
    match text {
        None => true,
        Some(text) => {
            text.is_empty() || is_blank(text) || split_lines(text).iter().any(|line| RE_FILTER.matches_start(line))
        }
    }
}

/// Whether `text` holds something visible: not empty, not only spaces or zero-width joiners.
pub fn text_chars_test(text: Option<&str>) -> bool {
    match text {
        Some(text) if text.chars().any(is_zero_width_joiner) => {
            let visible: String = text.chars().filter(|ch| !is_zero_width_joiner(*ch)).collect();
            !visible.is_empty() && !is_blank(&visible)
        }
        Some(text) => !text.is_empty() && !is_blank(text),
        None => false,
    }
}

/// Whether `source` names an image file.
pub fn is_image_file(source: Option<&str>) -> bool {
    match source {
        Some(source) => source.len() <= 8192 && IMAGE_EXTENSION.is_match(source),
        None => false,
    }
}

const PLACEHOLDER_IMAGES: [&str; 7] = ["blank", "dummy", "spacer", "placeholder", "pixel", "1x1", "transparent"];

/// An image element's source: a lazy-loading attribute, src, the first data-src* attribute naming
/// an image file, then the first image URL of a srcset. A placeholder src (blank.gif, spacer.png)
/// only when nothing else is found.
pub fn image_src(dom: &Dom, element: Node) -> Option<String> {
    let mut placeholder = None;
    for attr in ["data-src", "data-lazy-src", "data-original", "src"] {
        let source = dom.get_or_empty(element, attr).trim();
        if is_image_file(Some(source)) {
            let file = source.split('?').next().unwrap_or("").rsplit('/').next().unwrap_or("").to_lowercase();
            if attr == "src" && PLACEHOLDER_IMAGES.iter().any(|name| file.starts_with(name)) {
                placeholder = Some(source.to_owned());
                continue;
            }
            return Some(source.to_owned());
        }
    }
    let attrs = dom.attrs(element);
    let data_sources = attrs
        .iter()
        .filter(|(name, _)| name.starts_with("data-src") && !name.contains("srcset"))
        .map(|(_, value)| value.clone());
    let mut srcset_attrs: Vec<&str> = vec!["data-srcset", "srcset"];
    srcset_attrs.extend(
        attrs
            .iter()
            .map(|(name, _)| name.as_str())
            .filter(|name| name.contains("srcset") && !matches!(*name, "data-srcset" | "srcset")),
    );
    let srcsets = srcset_attrs.into_iter().flat_map(|attr| {
        dom.get_or_empty(element, attr)
            .split_whitespace()
            .map(|url| url.trim_end_matches(',').to_owned())
            .collect::<Vec<_>>()
    });
    data_sources.chain(srcsets).find(|value| is_image_file(Some(value))).or(placeholder)
}

/// `url` resolved against `base`: an absolute URL as it is written, a relative one joined;
/// empty when the base is malformed.
pub fn safe_relative_url(base: &str, url: &str) -> String {
    crate::urls::fix_relative_urls(base, url).unwrap_or_default()
}

/// The URL relative links resolve against: the first `<base href>` joined with the page's URL,
/// else the page's URL.
pub fn document_base_url(dom: &Dom, tree: Node, url: Option<&str>) -> Option<String> {
    for base in dom.iter_tags(tree, &["base"]) {
        if let Some(href) = dom.get(base, "href") {
            let href = href.trim();
            let joined = match url {
                Some(url) => safe_relative_url(url, href),
                None => href.to_owned(),
            };
            let usable = crate::urls::split(&joined)
                .is_some_and(|parts| matches!(parts.scheme.as_str(), "http" | "https") && !parts.netloc.is_empty());
            return if usable { Some(joined) } else { url.map(str::to_owned) };
        }
    }
    url.map(str::to_owned)
}

/// Whether a value declares the language: one of its primary language subtags ("de_DE, en_US"
/// declares de and en, not the regions) is it.
fn declares_language(value: &str, target: &str) -> bool {
    value
        .to_lowercase()
        .split(|ch: char| py_isspace(ch) || ch == ',' || ch == ';')
        .any(|part| part.split(['-', '_']).next() == Some(target))
}

/// Whether the page's meta elements leave the target language possible: the content language
/// declared (http-equiv), else the Open Graph locale, holds it; with `strict`, the `<html lang>`
/// too. A page that declares none passes.
pub fn check_html_lang(dom: &Dom, tree: Node, target_language: &str, strict: bool) -> bool {
    for attribute in ["http-equiv", "property"] {
        let expected = if attribute == "http-equiv" { "content-language" } else { "og:locale" };
        let metas: Vec<Node> = dom
            .iter_tags(tree, &["meta"])
            .into_iter()
            .filter(|meta| *meta != tree && dom.get(*meta, attribute) == Some(expected) && dom.has(*meta, "content"))
            .collect();
        if !metas.is_empty() {
            return metas.iter().any(|meta| declares_language(dom.get_or_empty(*meta, "content"), target_language));
        }
    }
    if strict {
        let roots: Vec<Node> =
            dom.iter_tags(tree, &["html"]).into_iter().filter(|html| dom.has(*html, "lang")).collect();
        if !roots.is_empty() {
            return roots.iter().any(|html| declares_language(dom.get_or_empty(*html, "lang"), target_language));
        }
    }
    true
}

/// The first ISO 639-1 code of a declared language ("en-US", "fr_FR", "de, en"); None for
/// "utf-8" or "eng".
pub fn language_code(value: &str) -> Option<String> {
    value.split(|ch: char| ch.is_whitespace() || ch == ',' || ch == ';').find_map(|part| {
        let code = part.split(['-', '_']).next().unwrap_or("").to_lowercase();
        (code.chars().count() == 2 && code.chars().all(|ch| ch.is_ascii_alphabetic())).then_some(code)
    })
}

/// Whether a language model reads the text (the `langid` feature); without one, the declared
/// language decides.
pub const LANGID: bool = cfg!(feature = "langid");

/// The language of the text, or of the comments when they are longer; None without a language
/// model.
pub fn language_classifier(text: &str, comments: &str) -> Option<String> {
    #[cfg(feature = "langid")]
    {
        let longer = if char_len(text) > char_len(comments) { text } else { comments };
        Some(crate::langid::classify(longer).0)
    }
    #[cfg(not(feature = "langid"))]
    {
        let _ = (text, comments);
        None
    }
}

/// The languages the language model can name; None without one.
pub fn detectable_languages() -> Option<Vec<String>> {
    #[cfg(feature = "langid")]
    {
        Some(crate::langid::languages())
    }
    #[cfg(not(feature = "langid"))]
    {
        None
    }
}

/// Whether the text is in another language than the target, as the language model reads it (the
/// markup can be wrong); the language read is kept in the document. A target the model cannot
/// name lets every text pass.
pub fn language_filter(text: &str, comments: &str, target_language: &str, document: &mut Document) -> bool {
    let detected = language_classifier(text, comments);
    if detected.is_some() {
        document.language.clone_from(&detected);
    }
    if detectable_languages().is_some_and(|languages| !languages.iter().any(|language| language == target_language)) {
        return false;
    }
    detected.is_some_and(|detected| detected != target_language)
}

/// The items in groups by key, the keys in the order first seen.
pub(crate) fn group_by_key<T>(items: impl IntoIterator<Item = (String, T)>) -> Vec<(String, Vec<T>)> {
    let mut positions: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<(String, Vec<T>)> = Vec::new();
    for (key, item) in items {
        match positions.get(&key) {
            Some(&position) => groups[position].1.push(item),
            None => {
                positions.insert(key.clone(), groups.len());
                groups.push((key, vec![item]));
            }
        }
    }
    groups
}

/// The number of characters (not bytes) of `text`.
pub fn char_len(text: &str) -> usize {
    text.chars().count()
}

/// The number of characters of the element's text, its words one space apart.
pub fn trimmed_len(dom: &Dom, node: Node) -> usize {
    char_len(&trim(&dom.text_content(node)))
}

/// The tree's texts trimmed (spaces kept in code), control characters out, attributes with a
/// namespace prefix out.
pub fn sanitize_tree(dom: &mut Dom, tree: Node) {
    for elem in dom.iter(tree) {
        let parent = dom.parent(elem);
        let parent_tag = parent.map(|parent| dom.tag(parent).to_owned()).unwrap_or_default();
        let tag = dom.tag(elem).to_owned();
        let preserve_space = SPACING_PROTECTED.contains(&tag.as_str())
            || SPACING_PROTECTED.contains(&parent_tag.as_str())
            || is_preformatted(dom, elem)
            || parent.is_some_and(|parent| is_preformatted(dom, parent));
        let trailing_space = FORMATTING_PROTECTED.contains(&tag.as_str())
            || FORMATTING_PROTECTED.contains(&parent_tag.as_str())
            || preserve_space;
        // a colon is reserved for namespaces in XML, and the trees declare none
        let attrs: Vec<(String, String)> =
            dom.attrs(elem).iter().filter(|(key, _)| !key.contains(':')).cloned().collect();
        if attrs.len() != dom.attrs(elem).len() {
            dom.set_attrs(elem, attrs);
        }
        if let Some(text) = dom.text(elem).filter(|text| !text.is_empty()).map(str::to_owned) {
            dom.set_text(elem, sanitize(&text, preserve_space, trailing_space));
        }
        if let Some(tail) = dom.tail(elem).filter(|tail| !tail.is_empty()).map(str::to_owned) {
            dom.set_tail(elem, sanitize(&tail, preserve_space, trailing_space));
        }
    }
}

/// Whether the element is a quote made from a `<pre>` that is no code: its layout matters.
pub fn is_preformatted(dom: &Dom, elem: Node) -> bool {
    dom.is(elem, "quote") && dom.get(elem, "rend") == Some("pre")
}

/// A whole number as Python's `int()` reads a string: spaces around, a sign, underscores between
/// digits.
pub fn python_int(text: &str) -> Option<i64> {
    let text = text.trim_matches(py_isspace);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let mut value: i64 = 0;
    for ch in digits.chars().filter(|ch| *ch != '_') {
        value = value.checked_mul(10)?.checked_add(i64::from(ch.to_digit(10)?))?;
    }
    Some(if negative { -value } else { value })
}

/// Today's date, `YYYY-MM-DD`, in local time.
pub fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

#[cfg(test)]
mod tests;
