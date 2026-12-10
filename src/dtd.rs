//! XML trees checked against a DTD, by the rules libxml2 applies to a document validated against
//! a DTD of its own (as lxml's `DTD.validate`): every element declared, its content as its model
//! says (a model that is ambiguous is no error), every attribute declared and of its type, the
//! required ones given, the fixed ones at their value, each ID once and each reference to one.
//! The root element may be any declared one.
//!
//! The DTD is read as an external subset: parameter entities, expanded where they are referenced
//! (with a space around them in a declaration), comments and processing instructions. General
//! entities and conditional sections are not read: the TEI DTD has none.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, OnceLock};

use regex::Regex;

use crate::tree::{Dom, Node};

/// The DTD the XML-TEI output follows.
pub static TEI_DTD: LazyLock<Dtd> =
    LazyLock::new(|| Dtd::parse(include_str!("../data/tei_corpus.dtd")).expect("the TEI DTD reads"));

/// What an element may hold.
#[derive(Debug)]
enum Content {
    Empty,
    Any,
    /// Text, and the elements named, in any order and number.
    Mixed(HashSet<String>),
    /// Elements only, as the expression over their symbols says.
    Children {
        expression: String,
        compiled: OnceLock<Regex>,
    },
}

/// The type of an attribute's value.
#[derive(Debug, PartialEq)]
enum AttributeType {
    Cdata,
    Id,
    Idref,
    Idrefs,
    Entity,
    Entities,
    Nmtoken,
    Nmtokens,
    Notation(Vec<String>),
    Enumeration(Vec<String>),
}

/// What an attribute is without a value.
#[derive(Debug, PartialEq)]
enum Default {
    Required,
    Implied,
    Fixed(String),
    Value(String),
}

#[derive(Debug)]
struct AttributeDecl {
    kind: AttributeType,
    default: Default,
}

/// A DTD: the elements and their attributes.
#[derive(Debug)]
pub struct Dtd {
    elements: HashMap<String, Content>,
    /// For each element, its attributes in the order they were declared (the first declaration
    /// of a name counts).
    attributes: HashMap<String, Vec<(String, AttributeDecl)>>,
    /// The symbol standing for each element name in the content expressions.
    symbols: HashMap<String, char>,
}

/// The symbol of a name no content expression holds.
const UNKNOWN_SYMBOL: char = '\u{10FFFD}';

fn is_blank(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r')
}

fn is_name_start(ch: char) -> bool {
    ch.is_alphabetic() || matches!(ch, '_' | ':') || (!ch.is_ascii() && !ch.is_whitespace() && ch as u32 >= 0xC0)
}

fn is_name_char(ch: char) -> bool {
    is_name_start(ch) || ch.is_ascii_digit() || matches!(ch, '-' | '.' | '\u{b7}') || ch.is_numeric()
}

/// Whether the text is an XML name.
fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(is_name_start) && chars.all(is_name_char)
}

/// Whether the text is a name token.
fn is_nmtoken(text: &str) -> bool {
    !text.is_empty() && text.chars().all(is_name_char)
}

/// The space-separated parts of a list value (names, tokens).
fn list_parts(value: &str) -> Vec<&str> {
    value.split(' ').filter(|part| !part.is_empty()).collect()
}

impl Dtd {
    /// The DTD of an external subset's text.
    pub fn parse(source: &str) -> Result<Dtd, String> {
        let mut dtd = Dtd { elements: HashMap::new(), attributes: HashMap::new(), symbols: HashMap::new() };
        let mut entities: HashMap<String, String> = HashMap::new();
        let mut declarations: Vec<(String, String)> = Vec::new();
        read_subset(source, &mut entities, &mut declarations)?;
        for (keyword, body) in declarations {
            match keyword.as_str() {
                "ELEMENT" => dtd.read_element(&body)?,
                "ATTLIST" => dtd.read_attlist(&body)?,
                _ => {}
            }
        }
        Ok(dtd)
    }

    /// The symbol of an element name, a new one for a name not seen yet.
    fn symbol(&mut self, name: &str) -> char {
        let next = self.symbols.len() as u32;
        *self.symbols.entry(name.to_owned()).or_insert_with(|| {
            // private use areas: U+E000.., then the supplementary ones
            let code = if next < 0x1900 { 0xE000 + next } else { 0xF0000 + next - 0x1900 };
            char::from_u32(code).expect("a private use character")
        })
    }

    fn read_element(&mut self, body: &str) -> Result<(), String> {
        let body = body.trim_matches(is_blank);
        let split = body.find(is_blank).ok_or_else(|| format!("an element declaration without content: {body}"))?;
        let (name, spec) = (body[..split].to_owned(), body[split..].trim_matches(is_blank));
        if self.elements.contains_key(&name) {
            return Ok(());
        }
        let content = match spec {
            "EMPTY" => Content::Empty,
            "ANY" => Content::Any,
            spec if spec.starts_with('(') && spec[1..].trim_start_matches(is_blank).starts_with("#PCDATA") => {
                let inner = spec.trim_end_matches('*').trim_end_matches(is_blank);
                let inner = inner.strip_prefix('(').and_then(|inner| inner.strip_suffix(')')).ok_or("a mixed model")?;
                let names = inner
                    .split('|')
                    .map(|part| part.trim_matches(is_blank))
                    .filter(|part| *part != "#PCDATA")
                    .map(str::to_owned)
                    .collect();
                Content::Mixed(names)
            }
            spec => {
                let mut parser = ModelParser { text: spec, position: 0 };
                let expression = parser.particle(self)?;
                Content::Children { expression: format!("^{expression}$"), compiled: OnceLock::new() }
            }
        };
        self.elements.insert(name, content);
        Ok(())
    }

    fn read_attlist(&mut self, body: &str) -> Result<(), String> {
        let mut tokens = Tokens { text: body, position: 0 };
        let element = tokens.word().ok_or("an attribute list without element")?.to_owned();
        let declared = self.attributes.entry(element).or_default();
        while let Some(name) = tokens.word() {
            let name = name.to_owned();
            let kind = if tokens.peek() == Some('(') {
                AttributeType::Enumeration(tokens.group()?)
            } else {
                match tokens.word().ok_or("an attribute without type")? {
                    "CDATA" => AttributeType::Cdata,
                    "ID" => AttributeType::Id,
                    "IDREF" => AttributeType::Idref,
                    "IDREFS" => AttributeType::Idrefs,
                    "ENTITY" => AttributeType::Entity,
                    "ENTITIES" => AttributeType::Entities,
                    "NMTOKEN" => AttributeType::Nmtoken,
                    "NMTOKENS" => AttributeType::Nmtokens,
                    "NOTATION" => AttributeType::Notation(tokens.group()?),
                    other => return Err(format!("an unknown attribute type: {other}")),
                }
            };
            let default = match tokens.peek() {
                Some('"' | '\'') => Default::Value(tokens.quoted()?),
                _ => match tokens.word().ok_or("an attribute without default")? {
                    "#REQUIRED" => Default::Required,
                    "#IMPLIED" => Default::Implied,
                    "#FIXED" => Default::Fixed(tokens.quoted()?),
                    other => return Err(format!("an unknown attribute default: {other}")),
                },
            };
            if !declared.iter().any(|(known, _)| *known == name) {
                declared.push((name, AttributeDecl { kind, default }));
            }
        }
        Ok(())
    }

    /// Whether the tree is valid against the DTD.
    pub fn validate(&self, dom: &Dom, tree: Node) -> bool {
        self.errors(dom, tree).is_empty()
    }

    /// What makes the tree invalid against the DTD; empty when it is valid.
    pub fn errors(&self, dom: &Dom, tree: Node) -> Vec<String> {
        let mut errors = Vec::new();
        let mut ids: HashSet<String> = HashSet::new();
        let mut references: Vec<String> = Vec::new();
        for elem in dom.iter(tree) {
            let tag = dom.tag(elem);
            let Some(content) = self.elements.get(tag) else {
                errors.push(format!("no declaration for element {tag}"));
                continue;
            };
            self.check_content(dom, elem, content, &mut errors);
            let declared = self.attributes.get(tag).map_or(&[][..], Vec::as_slice);
            for (name, value) in dom.attrs(elem) {
                let Some((_, decl)) = declared.iter().find(|(known, _)| known == name) else {
                    errors.push(format!("no declaration for attribute {name} of element {tag}"));
                    continue;
                };
                if !value_matches(&decl.kind, value) {
                    errors.push(format!("value {value:?} of attribute {name} of element {tag} is not of its type"));
                }
                if let Default::Fixed(fixed) = &decl.default
                    && fixed != value
                {
                    errors.push(format!("value of attribute {name} of element {tag} differs from its fixed value"));
                }
                match decl.kind {
                    AttributeType::Id if !ids.insert(value.clone()) => errors.push(format!("ID {value} defined twice")),
                    AttributeType::Idref => references.push(value.clone()),
                    AttributeType::Idrefs => references.extend(list_parts(value).into_iter().map(str::to_owned)),
                    _ => {}
                }
            }
            for (name, decl) in declared {
                if decl.default == Default::Required && dom.get(elem, name).is_none() {
                    errors.push(format!("element {tag} does not carry its required attribute {name}"));
                }
            }
        }
        for reference in references {
            if !ids.contains(&reference) {
                errors.push(format!("IDREF {reference} references no ID"));
            }
        }
        errors
    }

    fn check_content(&self, dom: &Dom, elem: Node, content: &Content, errors: &mut Vec<String>) {
        let tag = dom.tag(elem);
        let children = dom.children(elem);
        let texts = std::iter::once(dom.text(elem)).chain(children.iter().map(|child| dom.tail(*child)));
        match content {
            Content::Any => {}
            Content::Empty => {
                if !children.is_empty() || dom.text(elem).is_some_and(|text| !text.is_empty()) {
                    errors.push(format!("element {tag} was declared EMPTY and has content"));
                }
            }
            Content::Mixed(names) => {
                for child in children {
                    if !names.contains(dom.tag(*child)) {
                        errors.push(format!("element {} is not allowed in {tag}", dom.tag(*child)));
                    }
                }
            }
            Content::Children { expression, compiled } => {
                if texts.flatten().any(|text| !text.chars().all(is_blank)) {
                    errors.push(format!("element {tag} holds text where its model allows elements only"));
                    return;
                }
                let pattern = compiled.get_or_init(|| Regex::new(expression).expect("a content model compiles"));
                let symbols: String = children
                    .iter()
                    .map(|child| self.symbols.get(dom.tag(*child)).copied().unwrap_or(UNKNOWN_SYMBOL))
                    .collect();
                if !pattern.is_match(&symbols) {
                    errors.push(format!("the content of element {tag} does not follow its model"));
                }
            }
        }
    }
}

/// Whether an attribute value is of its declared type.
fn value_matches(kind: &AttributeType, value: &str) -> bool {
    match kind {
        AttributeType::Cdata => true,
        AttributeType::Id | AttributeType::Idref | AttributeType::Entity => is_name(value),
        AttributeType::Idrefs | AttributeType::Entities => {
            let parts = list_parts(value);
            !parts.is_empty() && parts.iter().all(|part| is_name(part))
        }
        AttributeType::Nmtoken => is_nmtoken(value),
        AttributeType::Nmtokens => {
            let parts = list_parts(value.trim_matches(is_blank));
            !parts.is_empty() && parts.iter().all(|part| is_nmtoken(part))
        }
        AttributeType::Notation(names) | AttributeType::Enumeration(names) => names.iter().any(|name| name == value),
    }
}

/// Read the declarations of a subset, a parameter entity referenced between them read in place.
fn read_subset(
    source: &str,
    entities: &mut HashMap<String, String>,
    declarations: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let mut rest = source;
    loop {
        let trimmed = rest.trim_start_matches(is_blank);
        if trimmed.is_empty() {
            return Ok(());
        }
        if let Some(after) = trimmed.strip_prefix("<!--") {
            let end = after.find("-->").ok_or("an unclosed comment")?;
            rest = &after[end + 3..];
        } else if let Some(after) = trimmed.strip_prefix("<?") {
            let end = after.find("?>").ok_or("an unclosed processing instruction")?;
            rest = &after[end + 2..];
        } else if let Some(after) = trimmed.strip_prefix('%') {
            let end = after.find(';').ok_or("an unclosed parameter entity reference")?;
            let name = &after[..end];
            let value = entities.get(name).cloned().ok_or_else(|| format!("an undeclared parameter entity: {name}"))?;
            read_subset(&value, entities, declarations)?;
            rest = &after[end + 1..];
        } else if trimmed.starts_with("<!") {
            let end = declaration_end(trimmed).ok_or("an unclosed declaration")?;
            read_declaration(&trimmed[2..end], entities, declarations)?;
            rest = &trimmed[end + 1..];
        } else {
            return Err(format!("unexpected text in the DTD: {}", trimmed.chars().take(40).collect::<String>()));
        }
    }
}

/// The index of the `>` that ends the declaration starting the text, quotes respected.
fn declaration_end(text: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (index, ch) in text.char_indices() {
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '>' => return Some(index),
            None => {}
        }
    }
    None
}

/// The text with its parameter entity references replaced, a space around each.
fn expand(text: &str, entities: &HashMap<String, String>, padded: bool) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut quote: Option<char> = None;
    while let Some(ch) = rest.chars().next() {
        if quote.is_none() && ch == '%' && rest[1..].starts_with(|next: char| is_name_start(next)) {
            let end = rest.find(';').ok_or("an unclosed parameter entity reference")?;
            let name = &rest[1..end];
            let value = entities.get(name).ok_or_else(|| format!("an undeclared parameter entity: {name}"))?;
            let expanded = expand(value, entities, padded)?;
            if padded {
                out.push(' ');
                out.push_str(&expanded);
                out.push(' ');
            } else {
                out.push_str(&expanded);
            }
            rest = &rest[end + 1..];
            continue;
        }
        if padded {
            match quote {
                Some(open) if ch == open => quote = None,
                None if ch == '"' || ch == '\'' => quote = Some(ch),
                _ => {}
            }
        }
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    Ok(out)
}

/// A character reference's character, references decoded in an entity value.
fn decode_character_references(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("&#") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find(';') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let reference = &after[..end];
        let code = match reference.strip_prefix('x') {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => reference.parse::<u32>().ok(),
        };
        match code.and_then(char::from_u32) {
            Some(ch) => out.push(ch),
            None => out.push_str(&rest[start..start + 2 + end + 1]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Record a declaration: a parameter entity's value, or an element or attribute list declaration
/// with its parameter entities expanded.
fn read_declaration(
    declaration: &str,
    entities: &mut HashMap<String, String>,
    declarations: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let keyword_end = declaration.find(is_blank).unwrap_or(declaration.len());
    let (keyword, body) = (&declaration[..keyword_end], &declaration[keyword_end..]);
    match keyword {
        "ENTITY" => {
            let mut tokens = Tokens { text: body, position: 0 };
            if tokens.peek() != Some('%') {
                // a general entity: none in the documents checked
                return Ok(());
            }
            tokens.position += 1;
            let name = tokens.word().ok_or("a parameter entity without name")?.to_owned();
            if matches!(tokens.peek(), Some('"' | '\'')) {
                let literal = tokens.quoted()?;
                let value = decode_character_references(&expand(&literal, entities, false)?);
                entities.entry(name).or_insert(value);
            }
            Ok(())
        }
        "ELEMENT" | "ATTLIST" => {
            declarations.push((keyword.to_owned(), expand(body, entities, true)?));
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The words, groups and quoted strings of a declaration.
struct Tokens<'a> {
    text: &'a str,
    position: usize,
}

impl<'a> Tokens<'a> {
    fn skip_blanks(&mut self) {
        let rest = &self.text[self.position..];
        self.position += rest.len() - rest.trim_start_matches(is_blank).len();
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_blanks();
        self.text[self.position..].chars().next()
    }

    fn word(&mut self) -> Option<&'a str> {
        self.skip_blanks();
        let rest = &self.text[self.position..];
        let end = rest.find(|ch: char| is_blank(ch) || matches!(ch, '(' | ')' | '"' | '\'')).unwrap_or(rest.len());
        if end == 0 {
            return None;
        }
        self.position += end;
        Some(&rest[..end])
    }

    fn quoted(&mut self) -> Result<String, String> {
        let quote = self.peek().ok_or("a missing quoted value")?;
        let rest = &self.text[self.position + 1..];
        let end = rest.find(quote).ok_or("an unclosed quoted value")?;
        self.position += end + 2;
        Ok(rest[..end].to_owned())
    }

    /// A parenthesized list of names: `(a | b | c)`.
    fn group(&mut self) -> Result<Vec<String>, String> {
        if self.peek() != Some('(') {
            return Err("a missing group".to_owned());
        }
        let rest = &self.text[self.position + 1..];
        let end = rest.find(')').ok_or("an unclosed group")?;
        self.position += end + 2;
        Ok(rest[..end].split('|').map(|part| part.trim_matches(is_blank).to_owned()).collect())
    }
}

/// An element content model as a regular expression over the symbols of element names.
struct ModelParser<'a> {
    text: &'a str,
    position: usize,
}

impl ModelParser<'_> {
    fn skip_blanks(&mut self) {
        let rest = &self.text[self.position..];
        self.position += rest.len() - rest.trim_start_matches(is_blank).len();
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_blanks();
        self.text[self.position..].chars().next()
    }

    /// A particle: a name or a group, and its occurrence.
    fn particle(&mut self, dtd: &mut Dtd) -> Result<String, String> {
        let base = if self.peek() == Some('(') {
            self.position += 1;
            let mut parts = vec![self.particle(dtd)?];
            let mut separator: Option<char> = None;
            loop {
                match self.peek() {
                    Some(')') => {
                        self.position += 1;
                        break;
                    }
                    Some(ch @ (',' | '|')) if separator.is_none_or(|open| open == ch) => {
                        separator = Some(ch);
                        self.position += 1;
                        parts.push(self.particle(dtd)?);
                    }
                    other => return Err(format!("an unexpected {other:?} in a content model")),
                }
            }
            match separator {
                Some('|') => format!("(?:{})", parts.join("|")),
                _ => format!("(?:{})", parts.concat()),
            }
        } else {
            self.skip_blanks();
            let rest = &self.text[self.position..];
            let end = rest.find(|ch: char| !is_name_char(ch)).unwrap_or(rest.len());
            if end == 0 {
                return Err(format!("a missing name in a content model at {:?}", &rest[..rest.len().min(20)]));
            }
            self.position += end;
            dtd.symbol(&rest[..end]).to_string()
        };
        let occurrence = match self.text[self.position..].chars().next() {
            Some(ch @ ('?' | '*' | '+')) => {
                self.position += 1;
                ch.to_string()
            }
            _ => String::new(),
        };
        Ok(format!("{base}{occurrence}"))
    }
}

#[cfg(test)]
mod tests;
