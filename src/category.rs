//! The Unicode general category of a character, in the Unicode version the fork's Python uses
//! (17.0; the `unicode-general-category` crate holds 16.0, where newer characters are unassigned
//! and so would not print).

mod table;

pub use table::UNICODE_VERSION;
pub use unicode_general_category::GeneralCategory;

/// The general category of `ch`.
pub fn get_general_category(ch: char) -> GeneralCategory {
    let code = ch as u32;
    let index = table::RUNS.partition_point(|(start, _)| *start <= code) - 1;
    table::RUNS[index].1
}

/// Characters with a digit value that are no decimal digits (superscripts, circled digits...):
/// with the decimal digits, what Python's `str.isdigit` takes.
const DIGITS_NOT_DECIMAL: [(u32, u32); 20] = [
    (0xB2, 0xB3),
    (0xB9, 0xB9),
    (0x1369, 0x1371),
    (0x19DA, 0x19DA),
    (0x2070, 0x2070),
    (0x2074, 0x2079),
    (0x2080, 0x2089),
    (0x2460, 0x2468),
    (0x2474, 0x247C),
    (0x2488, 0x2490),
    (0x24EA, 0x24EA),
    (0x24F5, 0x24FD),
    (0x24FF, 0x24FF),
    (0x2776, 0x277E),
    (0x2780, 0x2788),
    (0x278A, 0x2792),
    (0x10A40, 0x10A43),
    (0x10E60, 0x10E68),
    (0x11052, 0x1105A),
    (0x1F100, 0x1F10A),
];

/// A decimal digit of any script (general category Nd).
pub fn is_decimal(ch: char) -> bool {
    get_general_category(ch) == GeneralCategory::DecimalNumber
}

/// A digit as Python's `str.isdigit` sees it: a decimal digit, or another character with a digit
/// value.
pub fn is_digit(ch: char) -> bool {
    is_decimal(ch) || DIGITS_NOT_DECIMAL.iter().any(|(start, end)| (*start..=*end).contains(&(ch as u32)))
}

/// A letter (general category L).
pub fn is_alpha(ch: char) -> bool {
    matches!(
        get_general_category(ch),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
    )
}

/// The value of a decimal digit of any script: decimal digits come in runs from 0 to 9.
pub fn decimal_value(ch: char) -> Option<u32> {
    let code = ch as u32;
    let index = table::RUNS.partition_point(|(start, _)| *start <= code) - 1;
    let (start, category) = table::RUNS[index];
    (category == GeneralCategory::DecimalNumber).then_some((code - start) % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories() {
        assert_eq!(get_general_category('a'), GeneralCategory::LowercaseLetter);
        assert_eq!(get_general_category('A'), GeneralCategory::UppercaseLetter);
        assert_eq!(get_general_category(' '), GeneralCategory::SpaceSeparator);
        assert_eq!(get_general_category('\u{0}'), GeneralCategory::Control);
        // added in Unicode 17
        assert_eq!(get_general_category('\u{fbc8}'), GeneralCategory::OtherSymbol);
        assert_eq!(get_general_category('\u{10ffff}'), GeneralCategory::Unassigned);
        assert_eq!(table::UNICODE_VERSION, "17.0.0");
    }

    #[test]
    fn digits() {
        assert_eq!(decimal_value('7'), Some(7));
        assert_eq!(decimal_value('\u{0663}'), Some(3));
        assert_eq!(decimal_value('\u{1D7D9}'), Some(1));
        assert_eq!(decimal_value('a'), None);
        assert!(is_digit('\u{b2}') && !is_decimal('\u{b2}'));
        assert!(is_alpha('\u{e9}') && !is_alpha('1'));
    }
}
