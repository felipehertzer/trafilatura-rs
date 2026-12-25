//! XML text read into a tree: elements with their attributes as written (a namespace declaration
//! is an `xmlns` attribute, a prefixed name keeps its prefix), text and tails with the references
//! resolved and line ends normalized; comments and processing instructions are left out, their
//! tails kept.

use quick_xml::XmlVersion;
use quick_xml::events::{BytesRef, Event};
use quick_xml::reader::Reader;

use crate::tree::{Dom, Node};
use crate::xmlout::remove_blank_text;

/// The tree of an XML document, or what makes it no well-formed XML. With `remove_blank_text`,
/// blank texts go as the XML parser of that name drops them (see `remove_blank_text`).
pub fn fromstring(dom: &mut Dom, text: &str, remove_blank: bool) -> Result<Node, String> {
    let mut reader = Reader::from_str(text);
    let config = reader.config_mut();
    config.trim_text_start = false;
    config.trim_text_end = false;
    config.check_end_names = true;
    let mut stack: Vec<Node> = Vec::new();
    let mut root: Option<Node> = None;
    loop {
        let event = reader.read_event().map_err(|error| format!("{error} at {}", reader.buffer_position()))?;
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(start) | Event::Empty(start) => {
                let name = start.name().as_ref().to_owned();
                let elem = dom.element(&name);
                let mut attrs = Vec::new();
                for attribute in start.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;
                    let key = attribute.key.as_ref().to_owned();
                    let value =
                        attribute.normalized_value(XmlVersion::Implicit1_0).map_err(|error| error.to_string())?;
                    attrs.push((key, value.into_owned()));
                }
                dom.set_attrs(elem, attrs);
                match stack.last() {
                    Some(parent) => dom.append(*parent, elem),
                    None if root.is_none() => root = Some(elem),
                    None => return Err("more than one root element".to_owned()),
                }
                if !empty {
                    stack.push(elem);
                }
            }
            Event::End(_) => {
                stack.pop();
            }
            Event::Text(content) => add_text(dom, &stack, root, &content.xml_content(XmlVersion::Implicit1_0))?,
            Event::CData(content) => add_text(dom, &stack, root, &content.xml_content(XmlVersion::Implicit1_0))?,
            Event::GeneralRef(reference) => {
                let resolved = resolve_reference(&reference)?.ok_or("an undeclared entity")?;
                add_text(dom, &stack, root, &resolved)?;
            }
            Event::Eof => break,
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
        }
    }
    if !stack.is_empty() {
        return Err("an element left open".to_owned());
    }
    let root = root.ok_or("no root element")?;
    if remove_blank {
        remove_blank_text(dom, root);
    }
    Ok(root)
}

/// Text read where the parse is: after the last child of the open element, or in its own text;
/// only blanks outside the root.
fn add_text(dom: &mut Dom, stack: &[Node], root: Option<Node>, text: &str) -> Result<(), String> {
    let Some(&current) = stack.last() else {
        return if text.chars().all(|ch| matches!(ch, ' ' | '\t' | '\n' | '\r')) {
            Ok(())
        } else if root.is_some() {
            Err("text after the root element".to_owned())
        } else {
            Err("text before the root element".to_owned())
        };
    };
    dom.append_content(current, text.to_owned());
    Ok(())
}

/// The text a character or entity reference stands for: None for an entity that is not one of XML's own, an
/// error for a character that does not exist.
pub(crate) fn resolve_reference(reference: &BytesRef<'_>) -> Result<Option<String>, String> {
    if reference.is_char_ref() {
        return Ok(reference.resolve_char_ref().map_err(|error| error.to_string())?.map(String::from));
    }
    let text = match reference.xml_content(XmlVersion::Implicit1_0).as_ref() {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        _ => return Ok(None),
    };
    Ok(Some(text.to_owned()))
}

#[cfg(test)]
mod tests;
