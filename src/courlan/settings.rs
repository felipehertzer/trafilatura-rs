//! The lists the URL filters use.

/// Domains left out in strict mode: platforms, shops, adult sites, trackers (by label or
/// registrable domain).
pub const BLACKLIST: &[&str] = &[
    "360",
    "akamai",
    "aliexpress",
    "amzn",
    "amazon",
    "amazonaws",
    "baidu",
    "bit",
    "bongacams",
    "chaturbate",
    "cloudfront",
    "daftsex",
    "delicious",
    "digg",
    "ebay",
    "ebay-kleinanzeigen",
    "facebook",
    "feedburner",
    "flickr",
    "gettyimages",
    "gmx",
    "google",
    "gravatar",
    "http",
    "imgur",
    "immobilienscout24",
    "instagr",
    "instagram",
    "jd",
    "last",
    "linkedin",
    "live",
    "livejasmin",
    "localhost",
    "mail",
    "naver",
    "netflix",
    "office",
    "ok",
    "onlyfans",
    "otto",
    "paypal",
    "pinterest",
    "pornhub",
    "postbank",
    "qq",
    "reddit",
    "redtube",
    "sina",
    "sohu",
    "soundcloud",
    "spankbang",
    "taobao",
    "telegram",
    "tiktok",
    "tmall",
    "tnaflix",
    "twitch",
    "twitter",
    "twitpic",
    "txxx",
    "vk",
    "vkontakte",
    "vimeo",
    "web",
    "weibo",
    "whatsapp",
    "xhamster",
    "xnxx",
    "xvideos",
    "yahoo",
    "yandex",
    "youjizz",
    "youporn",
    "youtube",
    "youtu",
    "zoom",
];

/// The query parameters strict mode keeps.
pub const ALLOWED_PARAMS: &[&str] = &[
    "aid",
    "article_id",
    "artnr",
    "id",
    "itemid",
    "objectid",
    "p",
    "page",
    "pagenum",
    "page_id",
    "pid",
    "post",
    "postid",
    "product_id",
];

/// The query parameters that state a language.
pub const LANG_PARAMS: &[&str] = &["lang", "language"];

/// The values of a language parameter that name a target language.
pub fn target_langs(language: &str) -> Option<&'static [&'static str]> {
    match language {
        "de" => Some(&["de", "deutsch", "ger", "german"]),
        "en" => Some(&["en", "english", "eng"]),
        _ => None,
    }
}

/// The ISO 639-1 codes CLDR accepts.
const ISO_LANGS: &[&str] = &[
    "aa", "ab", "af", "ak", "am", "an", "ar", "as", "az", "ba", "be", "bg", "bh", "bm", "bn", "bo", "br", "bs", "ca",
    "ce", "co", "cs", "cu", "cv", "cy", "da", "de", "dv", "dz", "ee", "el", "en", "eo", "es", "et", "eu", "fa", "ff",
    "fi", "fo", "fr", "fy", "ga", "gd", "gl", "gn", "gu", "gv", "ha", "he", "hi", "hr", "ht", "hu", "hy", "ia", "id",
    "ie", "ig", "ii", "in", "io", "is", "it", "iu", "iw", "ja", "ji", "jv", "jw", "ka", "ki", "kk", "kl", "km", "kn",
    "ko", "ks", "ku", "kw", "ky", "la", "lb", "lg", "ln", "lo", "lt", "lu", "lv", "mg", "mi", "mk", "ml", "mn", "mo",
    "mr", "ms", "mt", "my", "nb", "nd", "ne", "nl", "nn", "no", "nr", "nv", "ny", "oc", "om", "or", "os", "pa", "pl",
    "ps", "pt", "qu", "rm", "rn", "ro", "ru", "rw", "sa", "sc", "sd", "se", "sg", "si", "sk", "sl", "sn", "so", "sq",
    "sr", "ss", "st", "su", "sv", "sw", "ta", "te", "tg", "th", "ti", "tk", "tl", "tn", "to", "tr", "ts", "tt", "tw",
    "ug", "uk", "ur", "uz", "ve", "vi", "vo", "wa", "wo", "xh", "yi", "yo", "za", "zh", "zu",
];

/// A URL segment as a language cue: 1 for the target language, -1 for another one, 0 for none.
pub fn langcodes_score(language: &str, segment: &str) -> i32 {
    let replaced = segment.replace('_', "-");
    let lang = replaced.split('-').next().unwrap_or("").to_lowercase();
    if !ISO_LANGS.contains(&lang.as_str()) {
        return 0;
    }
    if lang == language { 1 } else { -1 }
}
