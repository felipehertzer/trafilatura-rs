//! A text's fingerprint: a hash of the bag of its longer words, the same for texts that differ
//! only in spacing, punctuation and markup; and the counts of the texts seen, to leave out the
//! ones seen too often.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, RwLock};

use crate::category::{GeneralCategory, get_general_category};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE;
use blake2::Blake2b;
use blake2::digest::Digest;
use blake2::digest::consts::{U8, U12};

use crate::pattern::Pattern;
use crate::settings::Options;
use crate::tree::{Dom, Node};
use crate::utils::{char_len, trim};

static MARKUP: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("<[^<]+?>"));

/// Scripts written without spaces between words (Chinese, Japanese, Thai, Lao, Myanmar, Khmer):
/// a token there is a run of clauses joined by the script's punctuation, not one word.
static UNSPACED_SCRIPT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(
        "[\u{0e00}-\u{0eff}\u{1000}-\u{109f}\u{1780}-\u{17ff}\u{3040}-\u{30ff}\u{3400}-\u{4dbf}\u{4e00}-\u{9fff}\u{f900}-\u{faff}]",
    )
});

/// How many words the sample aims at.
const SAMPLE_LENGTH: usize = 64;

/// A letter or a number (the general categories L and N).
fn is_alphanumeric(ch: char) -> bool {
    use GeneralCategory::*;
    matches!(
        get_general_category(ch),
        UppercaseLetter
            | LowercaseLetter
            | TitlecaseLetter
            | ModifierLetter
            | OtherLetter
            | DecimalNumber
            | LetterNumber
            | OtherNumber
    )
}

fn is_mark(ch: char) -> bool {
    matches!(
        get_general_category(ch),
        GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark | GeneralCategory::EnclosingMark
    )
}

fn is_punctuation(ch: char) -> bool {
    use GeneralCategory::*;
    matches!(
        get_general_category(ch),
        ConnectorPunctuation
            | DashPunctuation
            | OpenPunctuation
            | ClosePunctuation
            | InitialPunctuation
            | FinalPunctuation
            | OtherPunctuation
    )
}

/// A word: letters and numbers only.
fn is_word(token: &str) -> bool {
    !token.is_empty() && token.chars().all(is_alphanumeric)
}

/// A word with combining marks (Thai, Tamil and Hindi vowel signs, decomposed accents).
fn is_word_with_marks(token: &str) -> bool {
    token.chars().all(|ch| is_alphanumeric(ch) || is_mark(ch)) && token.chars().any(is_alphanumeric)
}

fn is_sampled_word(token: &str) -> bool {
    is_word(token) || (!token.is_ascii() && is_word_with_marks(token))
}

/// The text's words: its tokens without the ASCII punctuation around them, the clauses of a
/// script without spaces split at its punctuation.
fn words(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for token in text.split_whitespace() {
        let token = token.trim_matches(|ch: char| ch.is_ascii_punctuation());
        if is_sampled_word(token) {
            found.push(token.to_owned());
        } else if UNSPACED_SCRIPT.is_match(token) {
            let spaced: String = token.chars().map(|ch| if is_punctuation(ch) { ' ' } else { ch }).collect();
            found.extend(
                spaced.split_whitespace().filter(|part| is_word(part) || is_word_with_marks(part)).map(str::to_owned),
            );
        }
    }
    if found.is_empty() {
        let spaced: String = text.chars().map(|ch| if is_punctuation(ch) { ' ' } else { ch }).collect();
        found = spaced.split_whitespace().filter(|part| is_sampled_word(part)).map(str::to_owned).collect();
    }
    found
}

/// The longest words of the text, as long as there are enough of them (half the sample).
pub fn sample_tokens(text: &str, length: usize) -> Vec<String> {
    let tokens = words(text);
    for shortest in (1..=4).rev() {
        let sample: Vec<&String> = tokens.iter().filter(|token| token.chars().count() > shortest).collect();
        if sample.len() * 2 >= length {
            return sample.into_iter().cloned().collect();
        }
    }
    tokens
}

/// A file-name-safe fingerprint of a text, its markup left out: a 12-byte BLAKE2b hash of its
/// word sample in 16 characters of URL-safe base64.
pub fn hash_filename(content: &str) -> String {
    let sample = sample_tokens(&MARKUP.replace_all(content, ""), SAMPLE_LENGTH).join(" ");
    URL_SAFE.encode(Blake2b::<U12>::digest(sample.as_bytes()))
}

/// A Charikar simhash of a text's word sample: texts sharing most of their words get hashes
/// differing in few bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Simhash {
    pub hash: u128,
    pub length: u32,
}

impl Simhash {
    /// The hash of a text, `length` bits long (64 by default, at most 128).
    pub fn new(text: &str, length: u32) -> Simhash {
        assert!(length <= 128, "a simhash of at most 128 bits");
        let mut vector = vec![0i64; length as usize];
        for token in sample_tokens(text, length as usize) {
            let digest = Blake2b::<U8>::digest(token.as_bytes());
            let token_hash = u64::from_be_bytes(digest.into()) as u128;
            for (bit, weight) in vector.iter_mut().enumerate() {
                *weight += if token_hash & (1 << bit) != 0 { 1 } else { -1 };
            }
        }
        let hash =
            vector.iter().enumerate().filter(|(_, weight)| **weight >= 0).fold(0u128, |hash, (bit, _)| hash | 1 << bit);
        Simhash { hash, length }
    }

    /// An existing hash: a number below 2^length, or its text (decimal with 18 to 22 digits,
    /// else hexadecimal), or None when it is none of these.
    pub fn validate(input: &str, length: u32) -> Option<u128> {
        let input = input.trim();
        let parsed = if input.len() >= 18 && input.len() <= 22 && input.chars().all(|ch| ch.is_ascii_digit()) {
            input.parse::<u128>().ok()
        } else {
            let hex = input.strip_prefix("0x").or_else(|| input.strip_prefix("0X")).unwrap_or(input).replace('_', "");
            u128::from_str_radix(&hex, 16).ok().filter(|_| !hex.starts_with(['+', '-']))
        };
        parsed.filter(|hash| length >= 128 || *hash < 1 << length)
    }

    /// An existing hash given as text (see `validate`), else the hash of the text; an existing
    /// hash of 0 is made again.
    pub fn with_existing(text: &str, length: u32, existing: &str) -> Simhash {
        match Simhash::validate(existing, length).filter(|hash| *hash != 0) {
            Some(hash) => Simhash { hash, length },
            None => Simhash::new(text, length),
        }
    }

    /// An existing hash given as a number (below 2^length), else the hash of the text; an existing
    /// hash of 0 is made again.
    pub fn with_existing_number(text: &str, length: u32, existing: i128) -> Simhash {
        let valid = u128::try_from(existing).ok().filter(|hash| *hash != 0 && (length >= 128 || *hash < 1 << length));
        match valid {
            Some(hash) => Simhash { hash, length },
            None => Simhash::new(text, length),
        }
    }

    /// The hash as lowercase hexadecimal.
    pub fn to_hex(&self) -> String {
        format!("{:x}", self.hash)
    }

    /// The similarity to another hash, from the share of bits they have in common.
    pub fn similarity(&self, other: &Simhash) -> f64 {
        (self.length as f64 - (self.hash ^ other.hash).count_ones() as f64) / self.length as f64
    }
}

/// The simhash of the content, in hexadecimal.
pub fn content_fingerprint(content: &str) -> String {
    Simhash::new(content, 64).to_hex()
}

/// A BLAKE2b digest `length` bytes long (1 to 64).
fn blake2b(data: &[u8], length: usize) -> Vec<u8> {
    use blake2::digest::consts::*;
    macro_rules! sized {
        ($($size:literal => $kind:ident),*) => {
            match length {
                $($size => Blake2b::<$kind>::digest(data).to_vec(),)*
                _ => panic!("a BLAKE2b digest is 1 to 64 bytes long, not {length}"),
            }
        };
    }
    sized!(1 => U1, 2 => U2, 3 => U3, 4 => U4, 5 => U5, 6 => U6, 7 => U7, 8 => U8, 9 => U9, 10 => U10, 11 => U11, 12 => U12, 13 => U13, 14 => U14, 15 => U15, 16 => U16, 17 => U17, 18 => U18, 19 => U19, 20 => U20, 21 => U21, 22 => U22, 23 => U23, 24 => U24, 25 => U25, 26 => U26, 27 => U27, 28 => U28, 29 => U29, 30 => U30, 31 => U31, 32 => U32, 33 => U33, 34 => U34, 35 => U35, 36 => U36, 37 => U37, 38 => U38, 39 => U39, 40 => U40, 41 => U41, 42 => U42, 43 => U43, 44 => U44, 45 => U45, 46 => U46, 47 => U47, 48 => U48, 49 => U49, 50 => U50, 51 => U51, 52 => U52, 53 => U53, 54 => U54, 55 => U55, 56 => U56, 57 => U57, 58 => U58, 59 => U59, 60 => U60, 61 => U61, 62 => U62, 63 => U63, 64 => U64)
}

/// A hash of the text's word sample, `length` bytes long (BLAKE2b, 1 to 64 bytes).
pub fn generate_bow_hash(text: &str, length: usize) -> Vec<u8> {
    blake2b(sample_tokens(text, SAMPLE_LENGTH).join(" ").as_bytes(), length)
}

/// The texts seen and how often: the least recently used one leaves when the cache is full.
#[derive(Debug)]
pub struct LruCache {
    maxsize: usize,
    inner: Mutex<Recency>,
}

#[derive(Clone, Debug, Default)]
struct Recency {
    /// The next use's rank.
    clock: u64,
    /// Each key's value and the rank of its last use.
    entries: HashMap<String, (i64, u64)>,
    /// The keys by the rank of their last use.
    order: BTreeMap<u64, String>,
}

impl Recency {
    fn touch(&mut self, key: &str) {
        if let Some((_, rank)) = self.entries.get_mut(key) {
            self.order.remove(rank);
            *rank = self.clock;
            self.order.insert(self.clock, key.to_owned());
            self.clock += 1;
        }
    }
}

impl LruCache {
    /// A cache holding up to `maxsize` texts (at least one).
    pub fn new(maxsize: usize) -> Result<LruCache, String> {
        if maxsize < 1 {
            return Err("maxsize must be at least 1".to_owned());
        }
        Ok(LruCache { maxsize, inner: Mutex::new(Recency::default()) })
    }

    pub fn maxsize(&self) -> usize {
        self.maxsize
    }

    /// The value of the key, now the most recently used, or -1.
    pub fn get(&self, key: &str) -> i64 {
        let mut inner = self.inner.lock().expect("the cache");
        let value = inner.entries.get(key).map(|(value, _)| *value);
        if value.is_some() {
            inner.touch(key);
        }
        value.unwrap_or(-1)
    }

    /// Store a value, the least recently used key leaving when the cache is full.
    pub fn put(&self, key: &str, value: i64) {
        let mut inner = self.inner.lock().expect("the cache");
        Self::put_in(&mut inner, key, value, self.maxsize);
    }

    fn put_in(inner: &mut Recency, key: &str, value: i64, maxsize: usize) {
        let rank = inner.clock;
        inner.clock += 1;
        if let Some((_, old_rank)) = inner.entries.insert(key.to_owned(), (value, rank)) {
            inner.order.remove(&old_rank);
        }
        inner.order.insert(rank, key.to_owned());
        if inner.entries.len() > maxsize
            && let Some((_, oldest)) = inner.order.pop_first()
        {
            inner.entries.remove(&oldest);
        }
    }

    /// The key's count raised by one; the count before, or -1 for a key not held.
    pub fn increment(&self, key: &str) -> i64 {
        let mut inner = self.inner.lock().expect("the cache");
        let previous = match inner.entries.remove(key) {
            Some((value, rank)) => {
                inner.order.remove(&rank);
                value
            }
            None => -1,
        };
        Self::put_in(&mut inner, key, previous.max(0) + 1, self.maxsize);
        previous
    }

    /// Forget every text.
    pub fn clear(&self) {
        *self.inner.lock().expect("the cache") = Recency::default();
    }

    /// How many texts the cache holds.
    pub fn len(&self) -> usize {
        self.inner.lock().expect("the cache").entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Clone for LruCache {
    /// A cache of its own with the same content.
    fn clone(&self) -> LruCache {
        LruCache { maxsize: self.maxsize, inner: Mutex::new(self.inner.lock().expect("the cache").clone()) }
    }
}

/// How many texts the shared cache holds.
pub const LRU_SIZE: usize = 4096;

/// The cache the extractions share, unless their options give one of their own.
static LRU_TEST: LazyLock<RwLock<Arc<LruCache>>> =
    LazyLock::new(|| RwLock::new(Arc::new(LruCache::new(LRU_SIZE).expect("a size"))));

/// The shared cache.
pub fn shared_cache() -> Arc<LruCache> {
    LRU_TEST.read().expect("the shared cache").clone()
}

/// Make `cache` the shared one; the one it replaces comes back.
pub fn replace_shared_cache(cache: LruCache) -> Arc<LruCache> {
    std::mem::replace(&mut *LRU_TEST.write().expect("the shared cache"), Arc::new(cache))
}

/// Forget the texts the extractions saw (the shared cache).
pub fn reset_caches() {
    shared_cache().clear();
}

/// The texts one extraction counted, so that it counts each one once.
pub type SeenTexts = Arc<Mutex<HashSet<String>>>;

/// Whether the element's text was seen too often: longer than the options' smallest checked size
/// and seen more than their most repetitions before. Each text counts once per extraction (the
/// options' seen texts), in the options' cache or the shared one.
pub fn duplicate_test(dom: &Dom, element: Node, options: &Options) -> bool {
    let teststring = trim(&dom.itertext(element).join(" "));
    let lru = options.dedup_cache.clone().unwrap_or_else(shared_cache);
    let previous = match &options.dedup_seen {
        None => lru.increment(&teststring),
        Some(seen) => {
            let mut seen = seen.lock().expect("the seen texts");
            if seen.contains(&teststring) {
                lru.get(&teststring) - 1
            } else {
                seen.insert(teststring.clone());
                lru.increment(&teststring)
            }
        }
    };
    char_len(&teststring) > options.min_duplcheck_size && previous > options.max_repetitions as i64
}

#[cfg(test)]
mod tests;

/// The share of characters two texts have in common, as Ratcliff and Obershelp's matching finds
/// them (the longest common block, then the same on each side of it): twice the matched
/// characters over the characters of both.
pub fn similarity_ratio(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    // where each character of b is, the popular ones left out in long texts
    let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
    for (j, ch) in b.iter().enumerate() {
        b2j.entry(*ch).or_default().push(j);
    }
    if b.len() >= 200 {
        let ntest = b.len() / 100 + 1;
        b2j.retain(|_, places| places.len() <= ntest);
    }
    let longest = |alo: usize, ahi: usize, blo: usize, bhi: usize| -> (usize, usize, usize) {
        let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for (i, ch) in a.iter().enumerate().take(ahi).skip(alo) {
            let mut next: HashMap<usize, usize> = HashMap::new();
            for &j in b2j.get(ch).map_or(&[][..], Vec::as_slice) {
                if j < blo {
                    continue;
                }
                if j >= bhi {
                    break;
                }
                let k = j.checked_sub(1).and_then(|previous| j2len.get(&previous)).copied().unwrap_or(0) + 1;
                next.insert(j, k);
                if k > bestsize {
                    (besti, bestj, bestsize) = (i + 1 - k, j + 1 - k, k);
                }
            }
            j2len = next;
        }
        // no junk: the block grows over equal characters on both sides
        while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
            (besti, bestj, bestsize) = (besti - 1, bestj - 1, bestsize + 1);
        }
        while besti + bestsize < ahi && bestj + bestsize < bhi && a[besti + bestsize] == b[bestj + bestsize] {
            bestsize += 1;
        }
        (besti, bestj, bestsize)
    };
    let mut queue = vec![(0, a.len(), 0, b.len())];
    let mut matched = 0;
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest(alo, ahi, blo, bhi);
        if k > 0 {
            matched += k;
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    2.0 * matched as f64 / (a.len() + b.len()) as f64
}

static STRIP_EXTENSION: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\.[^/?#]{2,63}$"));

/// Whether two domain names are alike: half of their characters or more in common, their last
/// extension left out.
pub fn is_similar_domain(reference: &str, new_string: &str) -> bool {
    let reference = STRIP_EXTENSION.replace_all(reference, "");
    let new_string = STRIP_EXTENSION.replace_all(new_string, "");
    similarity_ratio(&reference, &new_string) >= 0.5
}
