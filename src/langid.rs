//! Language identification with py3langid 0.4.0's model: langid.py's naive Bayes over byte n-grams,
//! 142 languages. The n-grams of a text are found by walking a state machine over its UTF-8 bytes;
//! each language's score is the sum, over the n-grams found, of the log of one plus the n-gram's
//! count times the n-gram's weight for the language, plus the language's prior. The model is read
//! from `data/langid.bin.zst` the first time it is needed.

use std::io::Read;
use std::sync::LazyLock;

use crate::category::{GeneralCategory, get_general_category};
use unicode_normalization::UnicodeNormalization;

/// The model as py3langid's training wrote it (see `Model::read` for the layout).
static MODEL_BYTES: &[u8] = include_bytes!("../data/langid.bin.zst");

static MODEL: LazyLock<Model> = LazyLock::new(|| {
    let mut packed = MODEL_BYTES;
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(&mut packed).expect("the language model");
    let mut raw = Vec::new();
    decoder.read_to_end(&mut raw).expect("the language model");
    Model::read(&raw)
});

struct Model {
    /// The language of each column; a language written in two scripts has two columns.
    classes: Vec<String>,
    /// Each language's log prior.
    priors: Vec<f32>,
    /// Each n-gram's weight for each language, as half-precision floats (n-gram by n-gram).
    weights: Vec<u16>,
    /// The state machine's transitions: rows of 256 next states, one row shared by many states.
    transitions: Vec<u32>,
    /// Where each state's row starts in `transitions`.
    row_start: Vec<u32>,
    /// The n-gram each state completes, or -1.
    output: Vec<i32>,
    /// The columns of a language that has two: the first, and the other one.
    alias_pairs: Vec<(usize, usize)>,
}

/// The lowest score: a language that scores nothing.
const FLOOR: f32 = f32::MIN;

impl Model {
    /// `LANGID1\0`, then the numbers of languages, n-grams, transition rows and states (u32), the
    /// languages (4 ASCII bytes each), the priors (f32), the weights (f16), the transitions (u32),
    /// each state's row (u32) and its n-gram (i32), all little-endian.
    fn read(raw: &[u8]) -> Model {
        assert_eq!(&raw[..8], b"LANGID1\0", "a language model");
        let mut at = 8;
        let mut take = |len: usize| {
            let slice = &raw[at..at + len];
            at += len;
            slice
        };
        let word = |bytes: &[u8]| u32::from_le_bytes(bytes.try_into().expect("four bytes"));
        let header: Vec<usize> = (0..4).map(|_| word(take(4)) as usize).collect();
        let (classes, features, rows, states) = (header[0], header[1], header[2], header[3]);
        let names: Vec<String> =
            (0..classes).map(|_| String::from_utf8_lossy(take(4)).trim_end_matches('\0').to_owned()).collect();
        let priors =
            take(classes * 4).chunks(4).map(|chunk| f32::from_le_bytes(chunk.try_into().expect("four"))).collect();
        let weights =
            take(features * classes * 2).chunks(2).map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]])).collect();
        let transitions = take(rows * 256 * 4).chunks(4).map(word).collect();
        let row_start = take(states * 4).chunks(4).map(|chunk| word(chunk) << 8).collect();
        let output =
            take(states * 4).chunks(4).map(|chunk| i32::from_le_bytes(chunk.try_into().expect("four"))).collect();
        let mut first = std::collections::HashMap::new();
        let mut alias_pairs = Vec::new();
        for (index, name) in names.iter().enumerate() {
            match first.get(name) {
                Some(&earlier) => alias_pairs.push((earlier, index)),
                None => {
                    first.insert(name.clone(), index);
                }
            }
        }
        Model { classes: names, priors, weights, transitions, row_start, output, alias_pairs }
    }

    /// The n-grams the bytes hold and how often, in the order first found.
    fn visits(&self, bytes: &[u8]) -> Vec<(usize, u32)> {
        let mut state = 0usize;
        let mut counts: Vec<(usize, u32)> = Vec::new();
        let mut position: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        for &byte in bytes {
            state = self.transitions[self.row_start[state] as usize + byte as usize] as usize;
            let feature = self.output[state];
            if feature >= 0 {
                let feature = feature as usize;
                match position.get(&feature) {
                    Some(&index) => counts[index].1 += 1,
                    None => {
                        position.insert(feature, counts.len());
                        counts.push((feature, 1));
                    }
                }
            }
        }
        counts
    }

    /// Each column's score; a language with two columns keeps the higher one in its first.
    fn scores(&self, text: &str) -> Vec<f32> {
        let bytes = encode(text);
        let visits = self.visits(&bytes);
        let classes = self.classes.len();
        let mut scores = vec![0f32; classes];
        if visits.is_empty() {
            scores.fill(FLOOR);
        } else {
            for (feature, count) in visits {
                let weight = (count as f32).ln_1p();
                let row = &self.weights[feature * classes..(feature + 1) * classes];
                for (score, half) in scores.iter_mut().zip(row) {
                    *score += weight * f16_to_f32(*half);
                }
            }
            for (score, prior) in scores.iter_mut().zip(&self.priors) {
                *score += prior;
            }
        }
        for &(first, other) in &self.alias_pairs {
            scores[first] = scores[first].max(scores[other]);
            scores[other] = FLOOR;
        }
        scores
    }
}

/// The text as the model reads it: lower-cased when it is all capitals, in NFC, as UTF-8.
fn encode(text: &str) -> Vec<u8> {
    let lowered = if is_all_capitals(text) { text.to_lowercase() } else { text.to_owned() };
    lowered.nfc().collect::<String>().into_bytes()
}

/// Whether the text has letters with case and all of them are capitals.
fn is_all_capitals(text: &str) -> bool {
    let mut cased = false;
    for ch in text.chars() {
        if ch.is_lowercase() || get_general_category(ch) == GeneralCategory::TitlecaseLetter {
            return false;
        }
        cased |= ch.is_uppercase();
    }
    cased
}

/// A half-precision float's value.
fn f16_to_f32(half: u16) -> f32 {
    let sign = u32::from(half >> 15) << 31;
    let exponent = u32::from((half >> 10) & 0x1f);
    let fraction = u32::from(half & 0x3ff);
    let bits = match (exponent, fraction) {
        (0, 0) => sign,
        (0, _) => {
            // subnormal: normalize
            let mut exponent = 127 - 15 + 1;
            let mut fraction = fraction;
            while fraction & 0x400 == 0 {
                fraction <<= 1;
                exponent -= 1;
            }
            sign | (exponent << 23) | ((fraction & 0x3ff) << 13)
        }
        (0x1f, 0) => sign | 0x7f80_0000,
        (0x1f, _) => sign | 0x7fc0_0000 | (fraction << 13),
        _ => sign | ((exponent + 127 - 15) << 23) | (fraction << 13),
    };
    f32::from_bits(bits)
}

/// The likeliest language of the text (an ISO 639 code) and its score.
pub fn classify(text: &str) -> (String, f32) {
    let model = &*MODEL;
    let scores = model.scores(text);
    let mut best = 0;
    for (index, score) in scores.iter().enumerate() {
        if *score > scores[best] {
            best = index;
        }
    }
    (model.classes[best].clone(), scores[best])
}

/// Every language the classifier can name.
pub fn languages() -> Vec<String> {
    let mut seen = Vec::new();
    for class in &MODEL.classes {
        if !seen.contains(class) {
            seen.push(class.clone());
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats() {
        for (half, value) in
            [(0x3c00, 1.0), (0xc000, -2.0), (0x3555, 0.333_251_95), (0x0001, 5.960_464_5e-8), (0x7bff, 65504.0)]
        {
            assert_eq!(f16_to_f32(half), value);
        }
    }

    #[test]
    fn languages_are_told_apart() {
        assert_eq!(classify("This is a test of the language identification.").0, "en");
        assert_eq!(classify("Dies ist ein Test der Spracherkennung, die gut funktioniert.").0, "de");
        assert_eq!(classify("Ceci est un test de l'identification des langues.").0, "fr");
        assert!(languages().len() > 90);
    }
}
