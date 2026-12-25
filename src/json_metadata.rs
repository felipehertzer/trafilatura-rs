//! Metadata from JSON-LD, and the normalization of bylines into author names.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde_json::{Map, Value};

use crate::pattern::Pattern;
use crate::settings::Document;
use crate::utils::{casefold, char_len, trim};
use crate::xmlout::unescape_html;

pub const JSON_ARTICLE_SCHEMA: &[&str] = &[
    "advertisercontentarticle",
    "analysisnewsarticle",
    "article",
    "askpublicnewsarticle",
    "backgroundnewsarticle",
    "blogposting",
    "discussionforumposting",
    "medicalscholarlyarticle",
    "newsarticle",
    "opinionnewsarticle",
    "report",
    "reportagenewsarticle",
    "reviewnewsarticle",
    "satiricalarticle",
    "scholarlyarticle",
    "socialmediaposting",
    "liveblogposting",
    "techarticle",
];
const JSON_OGTYPE_SCHEMA: &[&str] = &[
    "aboutpage",
    "checkoutpage",
    "collectionpage",
    "contactpage",
    "faqpage",
    "itempage",
    "medicalwebpage",
    "profilepage",
    "qapage",
    "realestatelisting",
    "searchresultspage",
    "webpage",
    "website",
    "article",
    "advertisercontentarticle",
    "newsarticle",
    "analysisnewsarticle",
    "askpublicnewsarticle",
    "backgroundnewsarticle",
    "opinionnewsarticle",
    "reportagenewsarticle",
    "reviewnewsarticle",
    "report",
    "satiricalarticle",
    "scholarlyarticle",
    "medicalscholarlyarticle",
    "socialmediaposting",
    "blogposting",
    "liveblogposting",
    "discussionforumposting",
    "techarticle",
    "blog",
    "jobposting",
];
const JSON_PUBLISHER_SCHEMA: &[&str] = &[
    "educationalorganization",
    "governmentorganization",
    "newsmediaorganization",
    "ngo",
    "organization",
    "researchorganization",
    "webpage",
    "website",
];

fn is_schema_type(kind: &str) -> bool {
    JSON_OGTYPE_SCHEMA.contains(&kind) || JSON_PUBLISHER_SCHEMA.contains(&kind) || kind == "person"
}

/// Markup and comments in a text.
pub static HTML_STRIP_TAGS: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"(?s)<!--.*?-->|<[^>]*>"));

pub static JSON_AUTHOR_1: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(r#"(?s)"author":[^}\[]+?"name?\\?": ?\\?"([^"\\]+)|"author"[^}\[]+?"names?".+?"([^"]+)"#)
});
pub static JSON_AUTHOR_2: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r#"(?s)"[Pp]erson"[^}]+?"names?".+?"([^"]+)"#));
static JSON_AUTHOR_REMOVE: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        r#",?(?:"\w+":?[:|,\[])?\{?"@type":"(?:[Ii]mageObject|[Oo]rganization|[Ww]eb[Pp]age)",[^}\[]+\}[\]|}]?"#,
    )
});
static JSON_PUBLISHER: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r#"(?s)"publisher":[^}]+?"name?\\?": ?\\?"([^"\\]+)"#));
static JSON_TYPE: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r#""@type"\s*:\s*(?:"([^"]*)"|\[([^\]]*)\])"#));
static JSON_CATEGORY: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r#""articleSection"\s*:\s*(?:"([^"\\]+)|\[([^\]]*)\])"#));
static JSON_STRING: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r#""([^"\\]+)""#));
static JSON_SCHEMA_ORG: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"^https?://(?:www\.)?schema\.org"));
static JSON_UNICODE: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\\u([0-9a-fA-F]{4})"));
static JSON_NAME: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r#"(?s)"@type":"[Aa]rticle", ?"name": ?"([^"\\]+)"#));
static JSON_HEADLINE: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r#"(?s)"headline": ?"([^"\\]+)"#));

const AUTHOR_ATTRS: &[&str] = &["givenName", "additionalName", "familyName"];
const MAX_KEYWORDS: usize = 50;

static AUTHOR_PREFIX: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(
        r"^(?:(?:[\wäöüß]+\s+){0,4}?by(?:\s+|$)|(?:[a-zäöüß]+(?:ed|t))? ?(?:written by|words by|words|by|von|from|por|par|door) )",
    )
});
static AUTHOR_VISUAL_CREDIT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(
        r"(?:\s*[|,;/]|\s+(?:and|with))?\s*\b(?:photography|photos?|pictures?|illustrations?|graphics?|video|visuals?)\s+by\b.*$",
    )
});
static AUTHOR_REMOVE_NUMBERS: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"(?:\b\d.|\d+\s).*$"));
static AUTHOR_FREQUENCY: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"(?<![\d.])\d+\.\d+(?![.\d])\s+[^\W\d_]"));
static AUTHOR_TWITTER: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"@\w+"));
static AUTHOR_REPLACE_JOIN: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[_+]|(?<!\d)\.|\.(?!\d)"));
static AUTHOR_REMOVE_NICKNAME: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(r#"["“({\[][^"”]+?[‘’"”')\]}]|(?<![^\W\d_])[‘’'][^"”]+?[‘’"”')\]}](?![^\W\d_])"#)
});
static AUTHOR_REMOVE_SPECIAL: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[^\w]+$|[:()?*$#!%/<>{}~¿]"));
static AUTHOR_REMOVE_PREPOSITION: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled_i(r"\b\s+(?:am|on|for|at|in|to|from|of|via|with|—|-|–)\s+.*"));
static AUTHOR_TRAILING_PREPOSITION: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"\s+(?:am|on|for|at|in|to|from|of|via|with|um|le|el|il)$"));
static AUTHOR_EMAIL: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b"));
pub static AUTHOR_SPLIT: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled_i(r"/|;|,|\||&|·|•|(?:^|\W)[ua]nd(?:$|\W)"));
static AUTHOR_WITH: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"(?:(^|[;|/,&•·])\s*|\s+)with\s+"));
static AUTHOR_FOREIGN_AND: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"(?<=[^\W\d_]) (?:y|e|und|et) (?=[A-ZÀ-Þ])"));
static AUTHOR_FULL_NAME: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::whole(r"[A-ZÀ-Þ][^\W\d_]*(?:\s+[A-ZÀ-Þ][^\W\d_]*)+", false));
static AUTHOR_SENTENCE_BREAK: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"(?<=[a-z]{2})\.\s+(?=[A-Z])"));
const AUTHOR_CREDIT_ROLE: &str = r"(?:presented|produced|written|read|edited|hosted|narrated|reported|compiled|researched|filmed|translated|curated|interviews?|text|words|reporting|additional\s+reporting|sound\s+design|mixing|music|exclusive|analysis|commentary)";
static AUTHOR_CREDIT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(&format!(
        r"\b(?:(?:photographs?|photos?|pictures?)\s+and\s+|(?:article|story|report|feature|piece)\s+)?{AUTHOR_CREDIT_ROLE}(?:\s+and\s+{AUTHOR_CREDIT_ROLE})*\s+(?:by|from)\b|\b(?:the\s+)?(?:executive\s+|senior\s+|series\s+|supervising\s+|associate\s+)?(?:producers?|editors?|presenters?|hosts?)\s+(?:is|was|are|were)\b|\b(?:the\s+)?executive\s+producers?\b|\b(?:view|see|read)\s+(?:all|more)\s+(?:posts|articles|stories)\s+by\b"
    ))
});
static AUTHOR_AS_TOLD_TO: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"[^;|/]*\bas\s+told\s+to\b"));
static AUTHOR_DATELINE: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        r"\s+(?:in|reporting\s+from)\s+[A-ZÀ-Þ][^,;|/&]*?(?:,\s*[A-ZÀ-Þ][^\s,;|/&]*)?(?=\s+(?:and|with)\s+|\s*[,;|/&]|$)",
    )
});
const AUTHOR_ROLE_WORDS: &[&str] = &[
    "editor",
    "correspondent",
    "reporter",
    "writer",
    "journalist",
    "producer",
    "columnist",
    "presenter",
    "host",
    "contributor",
    "critic",
    "photographer",
    "spokesperson",
    "spokesman",
    "spokeswoman",
    "commentator",
    "analyst",
    "anchor",
    "director",
    "manager",
    "professor",
    "fellow",
    "lecturer",
    "researcher",
    "historian",
    "founder",
    "officer",
    "economist",
    "scientist",
    "president",
    "chair",
    "adviser",
    "advisor",
    "consultant",
    "coordinator",
    "teacher",
    "ceo",
    "cmo",
    "cto",
    "cfo",
    "coo",
];
static AUTHOR_DESCRIPTION: LazyLock<Pattern> = LazyLock::new(|| {
    let mut words = AUTHOR_ROLE_WORDS.to_vec();
    words.sort_unstable();
    Pattern::compiled_i(&format!(r"\b(?:{})\b", words.join("|")))
});
const AUTHOR_CREDENTIALS: &[&str] = &[
    "rdn", "rd", "ld", "ea", "cfp", "cpa", "cfa", "phd", "md", "rn", "oam", "am", "ao", "ac", "mba", "msc", "bsc",
    "jd", "esq", "mph", "dvm", "gaicd", "faicd", "fca",
];
static AUTHOR_JOINED_NAME: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"\s+(?:and|with)\s+(?=[A-ZÀ-Þ][^\W\d_]*\s+[A-ZÀ-Þ])"));
static AUTHOR_PERSON_AHEAD: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"^\s*([A-ZÀ-Þ](?:[^\W\d_]|['’-])*)\s+([A-ZÀ-Þ](?:[^\W\d_]|['’-])*)"));
static AUTHOR_CREDENTIAL_LIKE: LazyLock<Pattern> = LazyLock::new(|| Pattern::whole(r"[A-Za-z]{2,5}\.?[®™]?", false));
static AUTHOR_EPISODE: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::whole(r"(?:episode|ep|part|series|season|chapter|vol(?:ume)?)\.?\s*\d+", true));
static AUTHOR_LINE_BREAK: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"\s*<br\s*/?>\s*"));
static AUTHOR_DOMAIN_BYLINE: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::whole(
        r"(?:www\.)?[\w-]+(?:\.[\w-]+)*\.(?:[a-z]{2}|com|net|org|info|news|media|online|site|biz|app|blog)",
        false,
    )
});
static AUTHOR_DOMAIN: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::whole(r"[\w-]+(?:\.[\w-]+)*\.(?:com|org|net|edu|gov|io|co|au|nz|uk)\b", true));
const AUTHOR_TITLE_WORDS: &[&str] = &[
    "and",
    "political",
    "senior",
    "chief",
    "deputy",
    "environment",
    "consumer",
    "technology",
    "diplomatic",
    "foreign",
    "business",
    "sports",
    "sport",
    "health",
    "science",
    "economics",
    "economic",
    "education",
    "arts",
    "culture",
    "music",
    "film",
    "food",
    "travel",
    "fashion",
    "property",
    "legal",
    "crime",
    "defence",
    "defense",
    "transport",
    "energy",
    "investigations",
    "investigative",
    "data",
    "digital",
    "national",
    "state",
    "regional",
    "rural",
    "world",
    "global",
    "europe",
    "asia",
    "pacific",
    "media",
    "social",
    "entertainment",
    "lifestyle",
    "finance",
    "markets",
    "managing",
    "executive",
    "associate",
    "assistant",
    "contributing",
    "special",
    "staff",
    "local",
    "community",
    "multimedia",
    "news",
    "features",
    "opinion",
    "politics",
    "climate",
    "medical",
];
static AUTHOR_SEGMENT: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[^;|/,&]+"));
pub const AUTHOR_LEGAL_FORMS: &[&str] = &[
    "inc",
    "llc",
    "llp",
    "ltd",
    "pty",
    "plc",
    "gmbh",
    "corp",
    "corporation",
    "limited",
    "incorporated",
    "bhd",
    "ulc",
    "pte",
];
static AUTHOR_LEGAL_COMMA: LazyLock<Pattern> = LazyLock::new(|| {
    let mut forms = AUTHOR_LEGAL_FORMS.to_vec();
    forms.sort_unstable();
    Pattern::compiled_i(&format!(r",\s*(?=(?:{})\b\.?\s*(?:[;|/&,]|$))", forms.join("|")))
});
static AUTHOR_SPEECH_VERB: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"\s+(?:say|says|said)$"));
const AUTHOR_SENTENCE_WORDS: &[&str] = &[
    "the", "is", "are", "was", "were", "be", "been", "will", "would", "can", "could", "has", "have", "had", "that",
    "this", "it", "its", "their", "they", "we", "you", "how", "why", "what", "when", "who", "not", "after", "before",
    "while", "into", "about", "than", "more", "most", "just", "all", "here", "there", "my", "your", "our", "his",
    "her", "him", "them", "she", "he", "do", "does", "did", "to", "for", "on", "out", "up", "over", "if", "or", "but",
    "so",
];
const AUTHOR_NAME_HOMOGRAPHS: &[&str] = &["will", "do", "my", "can", "he", "her", "you", "she", "so", "than"];
pub const NAME_PARTICLES: &[&str] = &[
    "al", "bin", "binti", "da", "das", "de", "del", "della", "den", "der", "di", "do", "dos", "du", "la", "le", "ter",
    "van", "von",
];
static AUTHOR_WORD: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[^\W\d_]+"));
static AUTHOR_GLUED_LABEL: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        r"^(?:[A-Z]{2,}\s+)*[A-Z]{2,}(?=([A-Z](?:[a-z]|['’][A-Z])[\w'’-]*) ([A-Z](?:[a-z]|['’][A-Z])[\w'’-]*)$)",
    )
});
const AUTHOR_NOT_NAME_WORDS: &[&str] = &[
    "news",
    "desk",
    "team",
    "staff",
    "group",
    "media",
    "network",
    "solutions",
    "services",
    "systems",
    "labs",
    "university",
    "college",
    "school",
    "institute",
    "australia",
    "international",
    "online",
    "magazine",
    "radio",
    "sports",
    "football",
    "motoring",
];
static AUTHOR_EMOJI_REMOVE: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        "[\u{2700}-\u{27be}\u{1f600}-\u{1f64f}\u{2600}-\u{26ff}\u{1f300}-\u{1f5ff}\u{1f900}-\u{1f9ff}\u{1fa70}-\u{1faff}\u{1f680}-\u{1f6ff}]+",
    )
});

fn is_not_person_word(word: &str) -> bool {
    AUTHOR_NOT_NAME_WORDS.contains(&word)
        || AUTHOR_ROLE_WORDS.contains(&word)
        || AUTHOR_TITLE_WORDS.contains(&word)
        || AUTHOR_LEGAL_FORMS.contains(&word)
}

/// Words of letters.
fn words(text: &str) -> Vec<&str> {
    AUTHOR_WORD.find_all(text).into_iter().map(|(start, end)| &text[start..end]).collect()
}

/// Whether the text has cased letters and all of them are capitals.
pub fn is_upper(text: &str) -> bool {
    let mut cased = false;
    for ch in text.chars() {
        if ch.is_lowercase() {
            return false;
        }
        if ch.is_uppercase() {
            cased = true;
        }
    }
    cased
}

/// Whether the text has cased letters and none of them is a capital.
pub fn is_lower(text: &str) -> bool {
    let mut cased = false;
    for ch in text.chars() {
        if ch.is_uppercase() {
            return false;
        }
        if ch.is_lowercase() {
            cased = true;
        }
    }
    cased
}

/// Each run of letters with its first letter a capital and the rest small.
pub fn title_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous_cased = false;
    for ch in text.chars() {
        let cased = ch.is_uppercase() || ch.is_lowercase();
        if cased && !previous_cased {
            out.extend(ch.to_uppercase());
        } else if cased {
            out.extend(ch.to_lowercase());
        } else {
            out.push(ch);
        }
        previous_cased = cased;
    }
    out
}

fn decode_unicode_escapes(text: &str) -> String {
    JSON_UNICODE.replace_with(text, |groups| {
        let (start, end) = groups[1].expect("the code");
        u32::from_str_radix(&text[start..end], 16).ok().and_then(char::from_u32).map(String::from).unwrap_or_default()
    })
}

/// Drop a job title after a name: "Tom McIlroy Political editor" is "Tom McIlroy".
fn strip_job_title(segment: &str) -> String {
    let tokens: Vec<&str> = segment.split_whitespace().collect();
    let probe = format!("{} ", tokens.join(" ").replace(':', ""));
    let start = AUTHOR_PREFIX
        .find(&probe)
        .filter(|(start, _)| *start == 0)
        .map_or(0, |(_, end)| probe[..end].split_whitespace().count());
    let role = tokens.iter().position(|token| AUTHOR_ROLE_WORDS.contains(&token.to_lowercase().as_str()));
    let Some(role) = role.filter(|role| *role >= start + 2) else { return segment.to_owned() };
    let name_end = start + if tokens[start].ends_with("'s") || tokens[start].ends_with("’s") { 1 } else { 2 };
    let mut end = role;
    while end > name_end
        && (is_lower(tokens[end - 1]) || AUTHOR_TITLE_WORDS.contains(&tokens[end - 1].to_lowercase().as_str()))
    {
        end -= 1;
    }
    let kept: Vec<&str> = tokens[..end].iter().chain(tokens[role + 1..].iter()).copied().collect();
    format!(" {} ", kept.join(" "))
}

fn split_on_separators(text: &str) -> Vec<&str> {
    text.split([';', '|', '/', ',', '&']).collect()
}

/// Separate two full names joined by a foreign "and"; keep a compound surname.
fn join_foreign_and(text: &str) -> String {
    let connectors = AUTHOR_FOREIGN_AND.find_all(text);
    if connectors.is_empty() {
        return text.to_owned();
    }
    let parts = AUTHOR_FOREIGN_AND.split(text);
    let mut joined = parts[0].to_owned();
    for ((start, end), part) in connectors.into_iter().zip(&parts[1..]) {
        let left = split_on_separators(&joined).last().copied().unwrap_or("").trim().to_owned();
        let right = split_on_separators(part).first().copied().unwrap_or("").trim().to_owned();
        let full = AUTHOR_FULL_NAME.is_match(&left) && AUTHOR_FULL_NAME.is_match(&right);
        joined.push_str(if full { "; " } else { &text[start..end] });
        joined.push_str(part);
    }
    joined
}

fn is_person_detail(segment: &str) -> bool {
    let text = segment.trim();
    if AUTHOR_CREDENTIALS.contains(&text.trim_matches(['.', '®', '™', ' ']).to_lowercase().as_str()) {
        return true;
    }
    if AUTHOR_EPISODE.is_match(text) || AUTHOR_DOMAIN.is_match(text) {
        return true;
    }
    words(text).into_iter().any(|word| {
        let word = word.to_lowercase();
        AUTHOR_NOT_NAME_WORDS.contains(&word.as_str()) || AUTHOR_LEGAL_FORMS.contains(&word.as_str())
    })
}

/// Whether a text opens with a person's name: two capitalised words, none a role, a word of a job
/// title or of an organisation.
fn is_person_ahead(text: &str) -> bool {
    let Some(groups) = AUTHOR_PERSON_AHEAD.captures(text) else { return false };
    groups[1..].iter().flatten().all(|(start, end)| {
        words(&text[*start..*end]).into_iter().all(|word| !is_not_person_word(&word.to_lowercase()))
    })
}

/// Split on `;|/&`, keeping the separators (at the odd places).
fn split_keeping_separators(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if matches!(ch, ';' | '|' | '/' | '&') {
            parts.push(std::mem::take(&mut current));
            parts.push(ch.to_string());
        } else {
            current.push(ch);
        }
    }
    parts.push(current);
    parts
}

static AND_WITH_START: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled_i(r"^\s*(?:and|with)\s"));

/// Drop what follows a name after a comma when it describes the person (a role and its
/// organisation, credentials, an organisation, a website, an episode).
fn drop_person_details(text: &str) -> String {
    let mut groups = split_keeping_separators(text);
    for index in (0..groups.len()).step_by(2) {
        let segments: Vec<String> = groups[index].split(',').map(str::to_owned).collect();
        let mut kept = vec![segments[0].clone()];
        let mut in_role = false;
        for segment in &segments[1..] {
            let mut segment = segment.clone();
            if AND_WITH_START.is_match(&segment) {
                in_role = false;
            } else if in_role {
                continue;
            } else if AUTHOR_DESCRIPTION.is_match(&segment) {
                in_role = true;
                let joined = AUTHOR_JOINED_NAME.find(&segment).map(|(_, end)| segment[end..].to_owned());
                match joined.filter(|rest| is_person_ahead(rest)) {
                    Some(rest) => {
                        segment = format!(" and {rest}");
                        in_role = false;
                    }
                    None => continue,
                }
            } else if is_person_detail(&segment) {
                in_role = !AUTHOR_CREDENTIAL_LIKE.is_match(segment.trim());
                continue;
            }
            kept.push(segment);
        }
        groups[index] = kept.join(",");
    }
    groups.concat()
}

/// A credit line made into a list of people.
fn separate_credits(text: &str) -> String {
    let text = join_foreign_and(text);
    let text = AUTHOR_SENTENCE_BREAK.replace_all(&text, "; ").into_owned();
    let text = AUTHOR_DATELINE.replace_all(&text, "").into_owned();
    let text = AUTHOR_CREDIT.replace_all(&text, "; ").into_owned();
    let text = AUTHOR_AS_TOLD_TO.replace_all(&text, "").into_owned();
    let text = AUTHOR_LEGAL_COMMA.replace_all(&text, " ").into_owned();
    let text = drop_person_details(&text);
    AUTHOR_SEGMENT.replace_with(&text, |groups| {
        let (start, end) = groups[0].expect("the match");
        strip_job_title(&text[start..end])
    })
}

/// Separate the person a "with" joins to the one before.
fn separate_with(text: &str) -> String {
    AUTHOR_WITH.replace_with(text, |groups| {
        let (start, end) = groups[0].expect("the match");
        match groups[1] {
            Some((group_start, group_end)) => format!("{} ", &text[group_start..group_end]),
            None => {
                if is_person_ahead(&text[end..]) {
                    "; ".to_owned()
                } else {
                    text[start..end].to_owned()
                }
            }
        }
    })
}

/// Whether a cleaned byline part can be a name: not a company, not a sentence.
fn is_name(author: &str) -> bool {
    let tokens = words(author);
    let lowered: Vec<String> = tokens.iter().map(|token| token.to_lowercase()).collect();
    match lowered.last() {
        None => return false,
        Some(last) if AUTHOR_LEGAL_FORMS.contains(&last.as_str()) => return false,
        _ => {}
    }
    let mut sentence = lowered.iter().filter(|word| AUTHOR_SENTENCE_WORDS.contains(&word.as_str())).count() as isize;
    let as_name = tokens.iter().zip(&lowered).all(|(token, word)| {
        token.chars().next().is_some_and(char::is_uppercase) || NAME_PARTICLES.contains(&word.as_str()) || word == "s"
    });
    if as_name {
        let names = lowered.iter().filter(|word| AUTHOR_NAME_HOMOGRAPHS.contains(&word.as_str())).count() as isize;
        if names >= 3 {
            return false;
        }
        sentence -= names;
    }
    sentence < 2 && !(sentence != 0 && lowered.len() >= 4)
}

/// Drop a capitals label glued to a two-word name: "CITY BEATChris Herde" is "Chris Herde".
fn drop_glued_label(author: &str) -> String {
    let Some(groups) = AUTHOR_GLUED_LABEL.captures(author) else { return author.to_owned() };
    let (_, end) = groups[0].expect("the match");
    let named: Vec<String> =
        groups[1..3].iter().flatten().map(|(start, end)| author[*start..*end].to_lowercase()).collect();
    if named.iter().any(|word| is_not_person_word(word)) {
        return author.to_owned();
    }
    author[end..].to_owned()
}

/// The letters of a name: "Ben Grubb" and "Bengrubb" are one name.
fn name_key(author: &str) -> String {
    let straightened = author.replace(['‘', '’'], "'");
    casefold(&words(&straightened).concat())
}

/// Whether `other` holds `name` as whole words: "Smith" in "John Smith", not "Rob Lee" in "Rob Leeson".
fn holds_name(other: &str, name: &str) -> bool {
    other.match_indices(name).any(|(start, found)| {
        !other[..start].chars().next_back().is_some_and(char::is_alphanumeric)
            && !other[start + found.len()..].chars().next().is_some_and(char::is_alphanumeric)
    })
}

/// `current` with the names of `author_string` added: what is no name (prefixes, roles, places,
/// companies, sentences) left out, each name once.
pub fn normalize_authors(current: Option<&str>, author_string: &str) -> Option<String> {
    let lowered = author_string.to_lowercase();
    if lowered.starts_with("http") || lowered.starts_with("www.") {
        return current.map(str::to_owned);
    }
    let mut new_authors: Vec<String> = current
        .into_iter()
        .flat_map(|names| names.split("; "))
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    let mut text = author_string.to_owned();
    if text.contains("\\u") {
        text = decode_unicode_escapes(&text);
    }
    if text.contains("&#") || text.contains("&amp;") {
        text = unescape_html(&text);
    }
    text = AUTHOR_EMAIL
        .replace_all(&HTML_STRIP_TAGS.replace_all(&AUTHOR_LINE_BREAK.replace_all(&text, ", "), ""), "")
        .into_owned();
    text = AUTHOR_VISUAL_CREDIT.replace_all(&text, "").into_owned();
    text = separate_with(&separate_credits(&text));
    for part in AUTHOR_SPLIT.split(&text) {
        let mut author = trim(part);
        author = AUTHOR_EMOJI_REMOVE.replace_all(&author, "").into_owned();
        author = AUTHOR_TWITTER.replace_all(&author, "").into_owned();
        if AUTHOR_DOMAIN_BYLINE.is_match(&author) {
            continue;
        }
        author = trim(&AUTHOR_REPLACE_JOIN.replace_all(&author, " "));
        author = trim(&AUTHOR_REMOVE_NICKNAME.replace_all(&author, ""));
        author = AUTHOR_REMOVE_SPECIAL.replace_all(&author, "").into_owned();
        author = AUTHOR_PREFIX.replacen(&author, 1, "").into_owned();
        author = drop_glued_label(&author);
        if !AUTHOR_FREQUENCY.is_match(&author) {
            author = AUTHOR_REMOVE_NUMBERS.replace_all(&author, "").into_owned();
        }
        author = AUTHOR_REMOVE_PREPOSITION.replace_all(&author, "").into_owned();
        author = AUTHOR_TRAILING_PREPOSITION.replace_all(&author, "").into_owned();
        author = trim(&AUTHOR_SPEECH_VERB.replace_all(&author, ""));
        if author.is_empty()
            || (char_len(&author) >= 50 && !author.contains(' ') && !author.contains('-'))
            || !is_name(&author)
        {
            continue;
        }
        let first_word_upper =
            words(&author).first().and_then(|word| word.chars().next()).is_some_and(char::is_uppercase);
        if !first_word_upper {
            author = title_case(&author);
        } else if author.contains(' ') && is_upper(&author) {
            author = author
                .split_inclusive(|ch: char| !ch.is_alphanumeric() && ch != '_')
                .map(|piece| {
                    let mut chars = piece.chars();
                    match chars.next() {
                        Some(first) => format!("{first}{}", chars.as_str().to_lowercase()),
                        None => String::new(),
                    }
                })
                .collect();
        }
        let key = name_key(&author);
        if !new_authors.iter().any(|name| name_key(name) == key) {
            new_authors.push(author);
        }
    }
    let fullest: Vec<String> = new_authors
        .iter()
        .filter(|name| !new_authors.iter().any(|other| other != *name && holds_name(other, name)))
        .cloned()
        .collect();
    if fullest.is_empty() {
        return current.map(str::to_owned);
    }
    Some(fullest.join("; ").trim_matches(|ch| ch == ';' || ch == ' ').to_owned())
}

/// Whether the candidate is a better site name than the one held.
pub fn is_plausible_sitename(metadata: &Document, candidate: Option<&str>, content_type: Option<&str>) -> bool {
    let Some(candidate) = candidate.filter(|candidate| !candidate.is_empty()) else { return false };
    match metadata.sitename.as_deref() {
        None | Some("") => true,
        Some(sitename) => {
            (char_len(sitename) < char_len(candidate) && content_type != Some("webpage"))
                || (sitename.starts_with("http") && !candidate.starts_with("http"))
        }
    }
}

fn as_list(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
    }
}

/// The name of a Person author (or of an Organization when asked); a bare string is a name.
fn json_author_name(author: &Value, organizations: bool) -> Option<String> {
    match author {
        Value::String(name) => Some(name.clone()),
        Value::Object(object) => {
            if let Some(kind) = object.get("@type") {
                let kinds: HashSet<String> = as_list(Some(kind))
                    .into_iter()
                    .filter_map(Value::as_str)
                    .map(|kind| kind.rsplit('/').next().unwrap_or(kind).to_lowercase())
                    .collect();
                let wanted = kinds.contains("person") || (organizations && kinds.contains("organization"));
                if !wanted {
                    return None;
                }
            }
            match object.get("name") {
                Some(Value::Array(names)) => {
                    let joined = names.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; ");
                    Some(joined.trim_matches(|ch| ch == ';' || ch == ' ').to_owned())
                }
                Some(Value::Object(inner)) => inner.get("name").and_then(Value::as_str).map(str::to_owned),
                Some(Value::String(name)) => Some(name.clone()),
                Some(_) => None,
                None if object.contains_key("givenName") && object.contains_key("familyName") => Some(
                    AUTHOR_ATTRS
                        .iter()
                        .filter_map(|key| object.get(*key).and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
                None => None,
            }
        }
        _ => None,
    }
}

fn json_keywords(value: &Value) -> Vec<String> {
    let items: Vec<String> = match value {
        Value::String(text) => text.split(',').map(str::to_owned).collect(),
        other => as_list(Some(other)).into_iter().filter_map(Value::as_str).map(str::to_owned).collect(),
    };
    let keywords: Vec<String> = items
        .into_iter()
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty() && !item.starts_with("http://") && !item.starts_with("https://"))
        .collect();
    if keywords.len() <= MAX_KEYWORDS { keywords } else { Vec::new() }
}

fn json_objects(parent: &Value) -> Vec<&Map<String, Value>> {
    let mut objects = Vec::new();
    for item in as_list(Some(parent)) {
        match item {
            Value::Object(object) => objects.push(object),
            Value::Array(_) => objects.extend(json_objects(item)),
            _ => {}
        }
    }
    objects
}

/// The text of a JSON-LD title value: the value, or the first in a list that holds text.
fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .find(|text| crate::metadata::first_value_text("title", &Value::from(*text)).is_some())
            .map(str::to_owned),
        _ => None,
    }
}

const TITLE_SUFFIX_SEPARATORS: &[char] = &['|', '-', '–', '—', '·', '•'];

/// Whether a meta title is the article headline plus a separated suffix.
pub fn is_branded_headline(title: &str, headline: &str, page_headlines: &HashSet<String>) -> bool {
    let title = trim(&unescape_html(title));
    let headline = trim(&unescape_html(headline));
    if headline.is_empty() || title == headline || !title.starts_with(&headline) {
        return false;
    }
    let separator = title[headline.len()..].trim_start().chars().next();
    if separator != Some('|') && page_headlines.contains(&casefold(&title)) {
        return false;
    }
    separator.is_some_and(|separator| TITLE_SUFFIX_SEPARATORS.contains(&separator))
}

/// Metadata from JSON-LD nodes (already out of their `@graph`).
pub fn process_parent(
    parents: &[Value],
    metadata: &mut Document,
    backup_sitename: Option<&str>,
    include_organization_authors: bool,
    page_headlines: &HashSet<String>,
) {
    let mut webpage_name: Option<String> = None;
    let all = Value::Array(parents.to_vec());
    for content in json_objects(&all) {
        if let Some(Value::Object(publisher)) = content.get("publisher") {
            let name = publisher.get("name").and_then(Value::as_str);
            if is_plausible_sitename(metadata, name, None) {
                metadata.sitename = name.map(str::to_owned);
            }
        }
        // the language declared in the markup comes first
        if metadata.language.as_deref().is_none_or(str::is_empty) {
            metadata.language = content.get("inLanguage").and_then(Value::as_str).and_then(crate::utils::language_code);
        }
        let Some(kind_value) = content.get("@type").filter(|kind| truthy(Some(kind))) else { continue };
        let kinds = as_list(Some(kind_value));
        let content_type = kinds
            .iter()
            .filter_map(|kind| kind.as_str())
            .find(|kind| is_schema_type(&kind.to_lowercase()))
            .map(str::to_owned)
            .unwrap_or_else(|| match kinds.first() {
                Some(Value::String(text)) => text.clone(),
                Some(other) => other.to_string(),
                None => String::new(),
            })
            .to_lowercase();
        if JSON_OGTYPE_SCHEMA.contains(&content_type.as_str()) && metadata.pagetype.is_none() {
            metadata.pagetype = Some(content_type.clone());
        }
        if JSON_PUBLISHER_SCHEMA.contains(&content_type.as_str()) {
            let candidate = ["name", "legalName", "alternateName"]
                .iter()
                .filter_map(|key| content.get(*key))
                .find(|value| truthy(Some(value)));
            let candidate_text = candidate.and_then(Value::as_str);
            if content_type == "webpage" {
                if webpage_name.is_none()
                    && let Some(name) = candidate_text
                {
                    webpage_name = Some(name.to_owned());
                }
            } else if is_plausible_sitename(metadata, candidate_text, Some(&content_type)) {
                metadata.sitename = candidate_text.map(str::to_owned);
            }
        } else if content_type == "person" {
            if let Some(name) = content.get("name").and_then(Value::as_str).filter(|name| !name.starts_with("http")) {
                metadata.author = normalize_authors(metadata.author.as_deref(), name);
            }
        } else if JSON_ARTICLE_SCHEMA.contains(&content_type.as_str()) {
            let mut authors = content.get("author").cloned();
            if let Some(Value::String(text)) = &authors
                && let Ok(parsed) = serde_json::from_str::<Value>(text)
            {
                authors = Some(parsed);
            }
            for author in as_list(authors.as_ref()) {
                if let Some(name) = json_author_name(author, include_organization_authors) {
                    metadata.author = normalize_authors(metadata.author.as_deref(), &name);
                }
            }
            if metadata.categories.is_empty()
                && let Some(sections) = content.get("articleSection")
            {
                metadata.categories = as_list(Some(sections))
                    .into_iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            if metadata.tags.is_empty()
                && let Some(keywords) = content.get("keywords")
            {
                metadata.tags = json_keywords(keywords);
            }
            let headline_value = if content.contains_key("name") && content_type == "article" {
                content.get("name")
            } else {
                content.get("headline")
            };
            if metadata.title.as_deref().is_none_or(str::is_empty) {
                if let Some(value) = headline_value {
                    metadata.title = value_text(value);
                }
            } else if let (Some(title), Some(Value::String(headline))) = (metadata.title.clone(), headline_value)
                && !headline.trim().is_empty()
                && is_branded_headline(&title, headline, page_headlines)
            {
                metadata.title = Some(headline.clone());
            }
        }
    }
    if backup_sitename.is_none_or(str::is_empty)
        && is_plausible_sitename(metadata, webpage_name.as_deref(), Some("webpage"))
    {
        metadata.sitename = webpage_name;
    }
}

/// A position as Python's `int()` reads a JSON value: a whole number, a float cut to its whole
/// part, a true or false, a string of digits; None for anything else.
fn position(value: Option<&Value>) -> Option<i128> {
    match value? {
        Value::Bool(flag) => Some(i128::from(*flag)),
        Value::Number(number) => number
            .as_i64()
            .map(i128::from)
            .or_else(|| number.as_u64().map(i128::from))
            .or_else(|| number.as_f64().filter(|float| float.is_finite()).map(|float| float.trunc() as i128)),
        Value::String(text) => crate::utils::python_int(text).map(i128::from),
        _ => None,
    }
}

/// The names and links of the first BreadcrumbList, also in @graph or under breadcrumb, in
/// position order; None if there is none.
pub fn extract_json_breadcrumbs(schema: &Value) -> Option<Vec<(String, Option<String>)>> {
    for parent in as_list(Some(schema)) {
        let Value::Object(object) = parent else { continue };
        if !is_schema_org_context(object.get("@context")) {
            continue;
        }
        let mut nodes = vec![parent];
        nodes.extend(as_list(object.get("@graph")));
        for node in nodes {
            let Value::Object(node_object) = node else { continue };
            for crumbs in [Some(node), node_object.get("breadcrumb")] {
                let Some(Value::Object(crumbs)) = crumbs else { continue };
                if !as_list(crumbs.get("@type")).iter().any(|kind| kind.as_str() == Some("BreadcrumbList")) {
                    continue;
                }
                let mut entries: Vec<&serde_json::Map<String, Value>> =
                    as_list(crumbs.get("itemListElement")).into_iter().filter_map(Value::as_object).collect();
                // sorted by position only when every entry has one
                if let Some(positions) =
                    entries.iter().map(|entry| position(entry.get("position"))).collect::<Option<Vec<i128>>>()
                {
                    let mut keyed: Vec<_> = positions.into_iter().zip(entries).collect();
                    keyed.sort_by_key(|(position, _)| *position);
                    entries = keyed.into_iter().map(|(_, entry)| entry).collect();
                }
                let mut results = Vec::new();
                for entry in entries {
                    let item = entry.get("item");
                    let name = Some(entry.get("name"))
                        .filter(|name| truthy(*name))
                        .flatten()
                        .or_else(|| item.and_then(Value::as_object).and_then(|item| item.get("name")));
                    let link = match item {
                        Some(Value::Object(item)) => {
                            Some(item.get("@id")).filter(|id| truthy(*id)).flatten().or_else(|| item.get("url"))
                        }
                        other => other,
                    };
                    if let Some(Value::String(name)) = name
                        && !name.is_empty()
                    {
                        let link = link.and_then(Value::as_str).filter(|link| !link.is_empty()).map(str::to_owned);
                        results.push((name.clone(), link));
                    }
                }
                return Some(results);
            }
        }
    }
    None
}

fn is_schema_org_context(context: Option<&Value>) -> bool {
    match context {
        Some(Value::String(text)) => JSON_SCHEMA_ORG.is_match(text),
        Some(Value::Object(object)) => is_schema_org_context(object.get("@vocab")),
        Some(Value::Array(items)) => items.iter().any(|item| is_schema_org_context(Some(item))),
        _ => false,
    }
}

/// Whether a JSON value counts as set: not null, false, zero, empty.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(object)) => !object.is_empty(),
    }
}

/// An article's image: its URL, or the URL of the node it references.
fn extract_json_image(value: Option<&Value>, references: &HashMap<String, &Value>) -> Option<String> {
    for item in as_list(value) {
        let mut item = item;
        if item.is_object() {
            if !truthy(item.get("url"))
                && !truthy(item.get("contentUrl"))
                && let Some(reference) = item.get("@id").and_then(Value::as_str)
            {
                item = references.get(reference).copied().unwrap_or(item);
            }
            let picked = if truthy(item.get("url")) { item.get("url") } else { item.get("contentUrl") };
            match picked {
                Some(found) => item = found,
                None => continue,
            }
        }
        if let Some(text) = item.as_str().map(str::trim).filter(|text| !text.is_empty()) {
            return Some(text.to_owned());
        }
    }
    None
}

/// Metadata from parsed JSON-LD.
pub fn extract_json(
    schema: &Value,
    metadata: &mut Document,
    backup_sitename: Option<&str>,
    include_organization_authors: bool,
    page_headlines: &HashSet<String>,
) {
    let mut parents: Vec<Value> = Vec::new();
    for parent in as_list(Some(schema)) {
        let Value::Object(object) = parent else { continue };
        if !is_schema_org_context(object.get("@context")) {
            continue;
        }
        if let Some(graph) = object.get("@graph") {
            parents.extend(as_list(Some(graph)).into_iter().cloned());
        } else if object
            .get("@type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.to_lowercase().contains("liveblogposting"))
            && object.contains_key("liveBlogUpdate")
        {
            parents.extend(as_list(object.get("liveBlogUpdate")).into_iter().cloned());
        } else {
            parents.push(parent.clone());
        }
    }
    if metadata.image.as_deref().is_none_or(str::is_empty) {
        let references: HashMap<String, &Value> = parents
            .iter()
            .filter_map(|node| node.get("@id").and_then(Value::as_str).map(|id| (id.to_owned(), node)))
            .collect();
        for node in &parents {
            if !node.is_object() {
                continue;
            }
            let kinds: Vec<String> =
                as_list(node.get("@type")).into_iter().filter_map(Value::as_str).map(str::to_lowercase).collect();
            if kinds.iter().any(|kind| JSON_ARTICLE_SCHEMA.contains(&kind.as_str())) {
                metadata.image = extract_json_image(node.get("image"), &references);
                if metadata.image.is_some() {
                    break;
                }
            }
        }
    }
    process_parent(&parents, metadata, backup_sitename, include_organization_authors, page_headlines);
}

/// The authors a pattern finds in JSON-LD text, each name with a space in it.
pub fn extract_json_author(text: &str, pattern: &Pattern) -> Option<String> {
    let mut text = text.to_owned();
    let mut authors: Option<String> = None;
    while let Some(groups) = pattern.captures(&text) {
        let name = groups[1..]
            .iter()
            .flatten()
            .map(|(start, end)| text[*start..*end].to_owned())
            .find(|name| !name.is_empty());
        let Some(name) = name.filter(|name| name.contains(' ')) else { break };
        authors = normalize_authors(authors.as_deref(), &name);
        text = pattern.replacen(&text, 1, "").into_owned();
    }
    authors.filter(|authors| !authors.is_empty())
}

/// Lone surrogates out and HTML entities decoded.
fn unescape_json_string(text: &str) -> String {
    unescape_html(text)
}

/// Escapes and markup out, trimmed.
pub fn normalize_json(text: &str) -> String {
    let mut text = text.to_owned();
    if text.contains('\\') {
        text = text.replace("\\n", "").replace("\\r", "").replace("\\t", "");
        text = decode_unicode_escapes(&text);
        text = unescape_json_string(&text);
    }
    trim(&HTML_STRIP_TAGS.replace_all(&text, ""))
}

/// Every string of parsed JSON normalized: markup out, entities decoded, trimmed.
pub fn normalize_json_values(value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(trim(&unescape_json_string(&HTML_STRIP_TAGS.replace_all(&text, "")))),
        Value::Array(items) => Value::Array(items.into_iter().map(normalize_json_values).collect()),
        Value::Object(object) => {
            Value::Object(object.into_iter().map(|(key, item)| (key, normalize_json_values(item))).collect())
        }
        other => other,
    }
}

/// Metadata read crudely from JSON-LD that does not parse.
pub fn extract_json_parse_error(text: &str, metadata: &mut Document) {
    let cleaned = JSON_AUTHOR_REMOVE.replace_all(text, "").into_owned();
    if let Some(author) =
        extract_json_author(&cleaned, &JSON_AUTHOR_1).or_else(|| extract_json_author(&cleaned, &JSON_AUTHOR_2))
    {
        metadata.author = Some(author);
    }
    if let Some(groups) = JSON_TYPE.captures(text) {
        let values: Vec<String> = match (groups[1], groups[2]) {
            (Some((start, end)), _) => vec![text[start..end].to_owned()],
            (None, Some((start, end))) => {
                let list = &text[start..end];
                JSON_STRING
                    .captures_all(list)
                    .into_iter()
                    .filter_map(|found| found[1].map(|(s, e)| list[s..e].to_owned()))
                    .collect()
            }
            _ => Vec::new(),
        };
        for value in values {
            let candidate = normalize_json(&value.to_lowercase());
            if JSON_OGTYPE_SCHEMA.contains(&candidate.as_str()) {
                metadata.pagetype = Some(candidate);
                break;
            }
        }
    }
    if text.contains("\"publisher\"")
        && let Some(groups) = JSON_PUBLISHER.captures(text)
        && let Some((start, end)) = groups[1]
        && !text[start..end].contains(',')
    {
        let candidate = normalize_json(&text[start..end]);
        if is_plausible_sitename(metadata, Some(&candidate), None) {
            metadata.sitename = Some(candidate);
        }
    }
    if let Some(groups) = JSON_CATEGORY.captures(text) {
        let categories: Vec<String> = match (groups[1], groups[2]) {
            (Some((start, end)), _) => vec![text[start..end].to_owned()],
            (None, Some((start, end))) => {
                let list = &text[start..end];
                JSON_STRING
                    .captures_all(list)
                    .into_iter()
                    .filter_map(|found| found[1].map(|(s, e)| list[s..e].to_owned()))
                    .collect()
            }
            _ => Vec::new(),
        };
        if !categories.is_empty() {
            metadata.categories = categories.iter().map(|category| normalize_json(category)).collect();
        }
    }
    for (key, pattern) in [("\"name\"", &*JSON_NAME), ("\"headline\"", &*JSON_HEADLINE)] {
        if text.contains(key)
            && metadata.title.as_deref().is_none_or(str::is_empty)
            && let Some(groups) = pattern.captures(text)
            && let Some((start, end)) = groups[1]
        {
            metadata.title = Some(normalize_json(&text[start..end]));
            break;
        }
    }
}

#[cfg(test)]
mod tests;
