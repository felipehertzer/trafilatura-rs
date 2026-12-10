//! Time zones in date strings (dateparser's `timezone_parser`): UTC offsets at the end of the
//! string, abbreviations anywhere, each with its offset from UTC.

use std::sync::LazyLock;

use fancy_regex::Regex as FancyRegex;
use serde_json::Value;

use super::locale::{fancy, sub};

/// A time zone's name and offset, in seconds.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Zone {
    pub(super) name: String,
    pub(super) offset: i64,
}

/// A family of time zones: at the string's end, each alternative tried in its order (the
/// `regex` module's reverse search); or anywhere, the zone listed first winning.
enum Family {
    AtEnd(Vec<(FancyRegex, usize)>, Vec<Zone>),
    Anywhere(FancyRegex, Vec<Zone>),
}

static FAMILIES: LazyLock<Vec<Family>> = LazyLock::new(|| {
    let mut families = Vec::new();
    for family in super::data().timezones.iter() {
        let replacements: Vec<(FancyRegex, String)> = family
            .get("replace")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|pair| {
                let pair = pair.as_array()?;
                Some((FancyRegex::new(pair.first()?.as_str()?).ok()?, pair.get(1)?.as_str()?.to_owned()))
            })
            .collect();
        let zones: Vec<(String, i64)> = family
            .get("timezones")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|zone| {
                let zone = zone.as_array()?;
                Some((zone.first()?.as_str()?.to_owned(), zone.get(1)?.as_i64()?))
            })
            .collect();
        for template in
            family.get("regex_patterns").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
        {
            let mut alternatives: Vec<String> = Vec::new();
            let mut timezones: Vec<Zone> = Vec::new();
            for (name, offset) in &zones {
                let variants = std::iter::once(name.clone())
                    .chain(replacements.iter().map(|(pattern, replacement)| sub(pattern, replacement, name)));
                for variant in variants {
                    alternatives.push(variant);
                    timezones.push(Zone { name: name.clone(), offset: *offset });
                }
            }
            if template.ends_with('$') {
                let compiled = alternatives
                    .iter()
                    .enumerate()
                    .filter_map(|(index, variant)| {
                        fancy(&format!("(?i){}", template.replace("%s", &format!("(?:{variant})"))))
                            .map(|regex| (regex, index))
                    })
                    .collect();
                families.push(Family::AtEnd(compiled, timezones));
            } else {
                let group = alternatives
                    .iter()
                    .enumerate()
                    .map(|(index, variant)| format!("(?P<tz{index}>{variant})"))
                    .collect::<Vec<_>>()
                    .join("|");
                if let Some(regex) = fancy(&format!("(?i){}", template.replace("%s", &format!("(?:{group})")))) {
                    families.push(Family::Anywhere(regex, timezones));
                }
            }
        }
    }
    families
});

/// The time zone in the string: its span (with the character before it and what ends it) and
/// the zone.
fn find_tz(text: &str) -> Option<((usize, usize), Zone)> {
    for family in FAMILIES.iter() {
        match family {
            Family::AtEnd(alternatives, zones) => {
                // every alternative holds a sign
                if !text.contains(['+', '-']) {
                    continue;
                }
                for (regex, index) in alternatives {
                    if let Ok(Some(found)) = regex.find(text) {
                        return Some(((found.start(), found.end()), zones[*index].clone()));
                    }
                }
            }
            Family::Anywhere(regex, zones) => {
                let mut best: Option<(usize, (usize, usize))> = None;
                let mut indexes: Vec<(String, usize)> = Vec::new();
                let mut position = 0;
                // overlapped matches: one at each place where one starts
                while position <= text.len() {
                    let Ok(Some(captures)) = regex.captures_from_pos(text, position) else { break };
                    let whole = captures.get(0).expect("the whole match");
                    let (start, end) = (whole.start(), whole.end());
                    let key = text[captures.get(1).map_or(start, |group| group.end())
                        ..captures.get(captures.len() - 1).map_or(end, |group| group.start())]
                        .to_lowercase();
                    let index = match indexes.iter().find(|(known, _)| *known == key) {
                        Some((_, index)) => *index,
                        None => {
                            let index = (0..zones.len())
                                .find(|index| captures.name(&format!("tz{index}")).is_some())
                                .unwrap_or(usize::MAX);
                            indexes.push((key, index));
                            index
                        }
                    };
                    if best.is_none_or(|(known, _)| index < known) {
                        best = Some((index, (whole.start(), whole.end())));
                    }
                    let Some(ch) = text[whole.start()..].chars().next() else { break };
                    position = whole.start() + ch.len_utf8();
                }
                if let Some((index, span)) = best.filter(|(index, _)| *index < zones.len()) {
                    return Some((span, zones[index].clone()));
                }
            }
        }
    }
    None
}

/// The string without its time zone (the character before it kept, a space put where letters
/// would meet), and the zone.
fn search_and_pop_tz(text: &str) -> Option<(String, Zone)> {
    let ((start, stop), zone) = find_tz(text)?;
    let kept = start + text[start..].chars().next().map_or(0, char::len_utf8);
    let glued = stop < text.len() && text[..stop].chars().next_back().is_some_and(crate::category::is_alpha);
    Some((format!("{}{}{}", &text[..kept], if glued { " " } else { "" }, &text[stop..]), zone))
}

/// The string without its time zone (and up to two more of the same offset), and the zone.
pub(super) fn pop_tz_offset(text: &str) -> (String, Option<Zone>) {
    let Some((mut text, zone)) = search_and_pop_tz(text) else { return (text.to_owned(), None) };
    for _ in 0..2 {
        match search_and_pop_tz(text.trim_end_matches(crate::utils::py_isspace)) {
            Some((rest, extra)) if extra.offset == zone.offset => text = rest,
            _ => break,
        }
    }
    (text, Some(zone))
}
