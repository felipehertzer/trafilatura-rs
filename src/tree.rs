//! The element tree the extraction works on: elements with a tag, ordered attributes, the text
//! before their first child (`text`) and the text after their end tag (`tail`). Every tree of one
//! extraction lives in one `Dom`; an element without a parent is the root of its own tree.
//!
//! Moving an element (append, insert) takes its tail along; `remove` drops it with its tail,
//! `drop_tree` keeps the tail in the document, `drop_tag` keeps the content.

use std::fmt::Write;
use std::sync::Arc;
/// An element of a `Dom`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Node(u32);

impl Node {
    /// The element's number in its `Dom`: elements made earlier have smaller numbers.
    pub fn id(self) -> u32 {
        self.0
    }
}

/// An element. Its tag and attributes are shared with its copies (copied on change): extraction copies whole
/// trees several times, and their tags and attributes rarely change after.
#[derive(Clone, Debug, Default)]
struct Data {
    tag: Arc<str>,
    attrs: Arc<Vec<(String, String)>>,
    text: Option<String>,
    tail: Option<String>,
    parent: Option<Node>,
    children: Vec<Node>,
}

/// The elements of one extraction.
#[derive(Clone, Debug, Default)]
pub struct Dom {
    nodes: Vec<Data>,
}

impl Dom {
    pub fn new() -> Dom {
        Dom::default()
    }

    fn data(&self, node: Node) -> &Data {
        &self.nodes[node.0 as usize]
    }

    fn data_mut(&mut self, node: Node) -> &mut Data {
        &mut self.nodes[node.0 as usize]
    }

    /// A new element, the root of its own tree.
    pub fn element(&mut self, tag: &str) -> Node {
        let node = Node(u32::try_from(self.nodes.len()).expect("fewer than 4G elements"));
        self.nodes.push(Data { tag: Arc::from(tag), ..Data::default() });
        node
    }

    /// A new element appended to `parent`.
    pub fn sub_element(&mut self, parent: Node, tag: &str) -> Node {
        let node = self.element(tag);
        self.append(parent, node);
        node
    }

    pub fn tag(&self, node: Node) -> &str {
        &self.data(node).tag
    }

    pub fn set_tag(&mut self, node: Node, tag: &str) {
        if &*self.data(node).tag != tag {
            self.data_mut(node).tag = Arc::from(tag);
        }
    }

    pub fn is(&self, node: Node, tag: &str) -> bool {
        &*self.data(node).tag == tag
    }

    pub fn attrs(&self, node: Node) -> &[(String, String)] {
        self.data(node).attrs.as_slice()
    }

    pub fn get(&self, node: Node, name: &str) -> Option<&str> {
        self.data(node).attrs.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    /// The attribute's value, empty when absent.
    pub fn get_or_empty(&self, node: Node, name: &str) -> &str {
        self.get(node, name).unwrap_or("")
    }

    pub fn has(&self, node: Node, name: &str) -> bool {
        self.get(node, name).is_some()
    }

    pub fn set(&mut self, node: Node, name: &str, value: &str) {
        let attrs = Arc::make_mut(&mut self.data_mut(node).attrs);
        match attrs.iter_mut().find(|(key, _)| key == name) {
            Some((_, existing)) => value.clone_into(existing),
            None => attrs.push((name.to_owned(), value.to_owned())),
        }
    }

    pub fn remove_attr(&mut self, node: Node, name: &str) -> Option<String> {
        let index = self.data(node).attrs.iter().position(|(key, _)| key == name)?;
        Some(Arc::make_mut(&mut self.data_mut(node).attrs).remove(index).1)
    }

    pub fn clear_attrs(&mut self, node: Node) {
        self.data_mut(node).attrs = Arc::default();
    }

    pub fn set_attrs(&mut self, node: Node, attrs: Vec<(String, String)>) {
        self.data_mut(node).attrs = Arc::new(attrs);
    }

    pub fn text(&self, node: Node) -> Option<&str> {
        self.data(node).text.as_deref()
    }

    /// The text, empty when there is none.
    pub fn text_or_empty(&self, node: Node) -> &str {
        self.text(node).unwrap_or("")
    }

    pub fn set_text(&mut self, node: Node, text: Option<String>) {
        self.data_mut(node).text = text;
    }

    pub fn tail(&self, node: Node) -> Option<&str> {
        self.data(node).tail.as_deref()
    }

    pub fn tail_or_empty(&self, node: Node) -> &str {
        self.tail(node).unwrap_or("")
    }

    pub fn set_tail(&mut self, node: Node, tail: Option<String>) {
        self.data_mut(node).tail = tail;
    }

    /// Add text at the end of the element's text (the text itself when it has none).
    pub fn append_text(&mut self, node: Node, text: String) {
        match &mut self.data_mut(node).text {
            Some(existing) => existing.push_str(&text),
            empty => *empty = Some(text),
        }
    }

    /// Add text at the end of the element's tail (the tail itself when it has none).
    pub fn append_tail(&mut self, node: Node, text: String) {
        match &mut self.data_mut(node).tail {
            Some(existing) => existing.push_str(&text),
            empty => *empty = Some(text),
        }
    }

    /// Add text at the end of the element's content: after its last child, or in its text when it has no child.
    pub fn append_content(&mut self, node: Node, text: String) {
        match self.last_child(node) {
            Some(last) => self.append_tail(last, text),
            None => self.append_text(node, text),
        }
    }

    pub fn parent(&self, node: Node) -> Option<Node> {
        self.data(node).parent
    }

    pub fn children(&self, node: Node) -> &[Node] {
        &self.data(node).children
    }

    /// The number of children.
    pub fn len(&self, node: Node) -> usize {
        self.data(node).children.len()
    }

    pub fn is_empty(&self, node: Node) -> bool {
        self.data(node).children.is_empty()
    }

    pub fn first_child(&self, node: Node) -> Option<Node> {
        self.data(node).children.first().copied()
    }

    pub fn last_child(&self, node: Node) -> Option<Node> {
        self.data(node).children.last().copied()
    }

    fn position(&self, node: Node) -> Option<(Node, usize)> {
        let parent = self.parent(node)?;
        let index = self.children(parent).iter().position(|child| *child == node).expect("a child of its parent");
        Some((parent, index))
    }

    /// The element's index among its parent's children.
    pub fn index(&self, node: Node) -> Option<usize> {
        self.position(node).map(|(_, index)| index)
    }

    pub fn next(&self, node: Node) -> Option<Node> {
        let (parent, index) = self.position(node)?;
        self.children(parent).get(index + 1).copied()
    }

    pub fn previous(&self, node: Node) -> Option<Node> {
        let (parent, index) = self.position(node)?;
        index.checked_sub(1).map(|index| self.children(parent)[index])
    }

    /// The following siblings, nearest first.
    pub fn following_siblings(&self, node: Node) -> Vec<Node> {
        match self.position(node) {
            Some((parent, index)) => self.children(parent)[index + 1..].to_vec(),
            None => Vec::new(),
        }
    }

    /// The preceding siblings, nearest first.
    pub fn preceding_siblings(&self, node: Node) -> Vec<Node> {
        match self.position(node) {
            Some((parent, index)) => self.children(parent)[..index].iter().rev().copied().collect(),
            None => Vec::new(),
        }
    }

    /// The ancestors, nearest first.
    pub fn ancestors(&self, node: Node) -> Vec<Node> {
        let mut found = Vec::new();
        let mut current = self.parent(node);
        while let Some(parent) = current {
            found.push(parent);
            current = self.parent(parent);
        }
        found
    }

    pub fn has_ancestor(&self, node: Node, pred: impl Fn(&str) -> bool) -> bool {
        let mut current = self.parent(node);
        while let Some(parent) = current {
            if pred(self.tag(parent)) {
                return true;
            }
            current = self.parent(parent);
        }
        false
    }

    /// The root of the element's tree.
    pub fn root(&self, node: Node) -> Node {
        let mut current = node;
        while let Some(parent) = self.parent(current) {
            current = parent;
        }
        current
    }

    /// Whether `ancestor` is `node` or contains it.
    pub fn contains(&self, ancestor: Node, node: Node) -> bool {
        let mut current = Some(node);
        while let Some(found) = current {
            if found == ancestor {
                return true;
            }
            current = self.parent(found);
        }
        false
    }

    /// The element and its descendants, in document order.
    pub fn iter(&self, node: Node) -> Vec<Node> {
        let mut found = Vec::new();
        let mut stack = vec![node];
        while let Some(current) = stack.pop() {
            found.push(current);
            stack.extend(self.children(current).iter().rev());
        }
        found
    }

    /// The element and its descendants with one of `tags`, in document order.
    pub fn iter_tags(&self, node: Node, tags: &[&str]) -> Vec<Node> {
        self.iter(node).into_iter().filter(|found| tags.contains(&self.tag(*found))).collect()
    }

    /// The descendants, in document order.
    pub fn descendants(&self, node: Node) -> Vec<Node> {
        let mut found = self.iter(node);
        found.remove(0);
        found
    }

    /// Every text of the element in document order: its text, then each child's texts and tail;
    /// not the element's own tail.
    pub fn itertext(&self, node: Node) -> Vec<&str> {
        let mut found = Vec::new();
        // An element to enter, or one whose tail comes next.
        let mut stack = vec![(node, false)];
        while let Some((current, leaving)) = stack.pop() {
            if leaving {
                if let Some(tail) = self.tail(current) {
                    found.push(tail);
                }
                continue;
            }
            if let Some(text) = self.text(current) {
                found.push(text);
            }
            for child in self.children(current).iter().rev() {
                stack.push((*child, true));
                stack.push((*child, false));
            }
        }
        found
    }

    /// The element's texts joined.
    pub fn text_content(&self, node: Node) -> String {
        self.itertext(node).concat()
    }

    /// Take `node` out of its parent, with its tail.
    pub fn detach(&mut self, node: Node) {
        if let Some((parent, index)) = self.position(node) {
            self.data_mut(parent).children.remove(index);
            self.data_mut(node).parent = None;
        }
    }

    /// Append `child` to `parent`, moving it (with its tail) from where it was.
    pub fn append(&mut self, parent: Node, child: Node) {
        self.detach(child);
        self.data_mut(parent).children.push(child);
        self.data_mut(child).parent = Some(parent);
    }

    /// Insert `child` at `index` among `parent`'s children (the end when past it).
    pub fn insert(&mut self, parent: Node, index: usize, child: Node) {
        self.detach(child);
        let children = &mut self.data_mut(parent).children;
        let index = index.min(children.len());
        children.insert(index, child);
        self.data_mut(child).parent = Some(parent);
    }

    /// Put `other` right after `node` (after its tail); each keeps its own tail.
    pub fn add_next(&mut self, node: Node, other: Node) {
        if let Some((parent, index)) = self.position(node) {
            self.detach(other);
            let index = self.index(node).unwrap_or(index);
            self.data_mut(parent).children.insert(index + 1, other);
            self.data_mut(other).parent = Some(parent);
        }
    }

    /// Put `other` right before `node`.
    pub fn add_previous(&mut self, node: Node, other: Node) {
        if let Some((parent, _)) = self.position(node) {
            self.detach(other);
            let index = self.index(node).expect("still a child");
            self.data_mut(parent).children.insert(index, other);
            self.data_mut(other).parent = Some(parent);
        }
    }

    /// Remove `node` from its parent with its tail.
    pub fn remove(&mut self, node: Node) {
        self.detach(node);
    }

    /// Remove `node` and its subtree, keeping its tail in the document: on the previous sibling's
    /// tail, or the parent's text.
    pub fn drop_tree(&mut self, node: Node) {
        self.lift_tail(node);
        self.detach(node);
    }

    /// Move the element's tail to the text right before the element: the previous sibling's tail, or
    /// the parent's text.
    pub fn lift_tail(&mut self, node: Node) {
        let Some((parent, index)) = self.position(node) else { return };
        if let Some(tail) = self.data_mut(node).tail.take().filter(|tail| !tail.is_empty()) {
            self.attach_text_before(parent, index, tail);
        }
    }

    /// Add `text` where the content at `index` of `parent` starts: the previous child's tail, or
    /// the parent's text.
    fn attach_text_before(&mut self, parent: Node, index: usize, text: String) {
        match index.checked_sub(1).map(|before| self.children(parent)[before]) {
            Some(previous) => self.append_tail(previous, text),
            None => self.append_text(parent, text),
        }
    }

    /// Remove the element's tag, keeping its text, children and tail in its place.
    pub fn drop_tag(&mut self, node: Node) {
        let Some((parent, index)) = self.position(node) else { return };
        let text = self.data_mut(node).text.take();
        let tail = self.data_mut(node).tail.take();
        let children = std::mem::take(&mut self.data_mut(node).children);
        if let Some(text) = text {
            self.attach_text_before(parent, index, text);
        }
        let parent_children = &mut self.nodes[parent.0 as usize].children;
        parent_children.splice(index..=index, children.iter().copied());
        for child in &children {
            self.data_mut(*child).parent = Some(parent);
        }
        self.data_mut(node).parent = None;
        if let Some(tail) = tail {
            let after = index + children.len();
            self.attach_text_before(parent, after, tail);
        }
    }

    /// Unwrap every descendant of `node` whose tag `matches` (the element itself is kept).
    pub fn strip_tags(&mut self, node: Node, matches: impl Fn(&str) -> bool) {
        for found in self.descendants(node) {
            if matches(self.tag(found)) {
                self.drop_tag(found);
            }
        }
    }

    /// Remove every descendant of `node` whose tag `matches`, with its tail or keeping it.
    pub fn strip_elements(&mut self, node: Node, matches: impl Fn(&str) -> bool, with_tail: bool) {
        for found in self.descendants(node) {
            if self.parent(found).is_some() && self.contains(node, found) && matches(self.tag(found)) {
                if with_tail {
                    self.remove(found);
                } else {
                    self.drop_tree(found);
                }
            }
        }
    }

    /// Remove the element's children, text, tail and attributes.
    pub fn clear(&mut self, node: Node) {
        for child in self.children(node).to_vec() {
            self.data_mut(child).parent = None;
        }
        let data = self.data_mut(node);
        data.children.clear();
        data.attrs = Arc::default();
        data.text = None;
        data.tail = None;
    }

    /// The element and what it holds as HTML, as lxml.html's `tostring` writes it (without its tail; comments
    /// are not kept by the parser).
    pub fn to_html(&self, tree: Node) -> String {
        let dom = self;
        const VOID: [&str; 14] = [
            "area", "base", "basefont", "br", "col", "embed", "frame", "hr", "img", "input", "isindex", "link", "meta",
            "param",
        ];
        let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let mut out = String::new();
        let mut stack = vec![(tree, false)];
        while let Some((current, closing)) = stack.pop() {
            let tag = dom.tag(current);
            let raw = matches!(dom.parent(current).map(|parent| dom.tag(parent)), Some("script" | "style"));
            if closing {
                if !VOID.contains(&tag) {
                    out.push_str("</");
                    out.push_str(tag);
                    out.push('>');
                }
                if current != tree
                    && let Some(tail) = dom.tail(current)
                {
                    out.push_str(&if raw { tail.to_owned() } else { escape(tail) });
                }
                continue;
            }
            out.push('<');
            out.push_str(tag);
            for (name, value) in dom.attrs(current) {
                out.push(' ');
                out.push_str(name);
                out.push_str("=\"");
                out.push_str(&escape(value).replace('"', "&quot;"));
                out.push('"');
            }
            out.push('>');
            if let Some(text) = dom.text(current) {
                out.push_str(&if matches!(tag, "script" | "style") { text.to_owned() } else { escape(text) });
            }
            stack.push((current, true));
            for child in dom.children(current).iter().rev() {
                stack.push((*child, false));
            }
        }
        out
    }

    /// A deep copy of the element (its tail too), the root of a new tree.
    pub fn deep_copy(&mut self, node: Node) -> Node {
        let root = self.copy_one(node);
        let mut stack = vec![(node, root)];
        while let Some((source, copy)) = stack.pop() {
            let count = self.children(source).len();
            self.data_mut(copy).children.reserve_exact(count);
            for index in 0..count {
                let child = self.children(source)[index];
                let child_copy = self.copy_one(child);
                self.data_mut(child_copy).parent = Some(copy);
                self.data_mut(copy).children.push(child_copy);
                stack.push((child, child_copy));
            }
        }
        root
    }

    /// A new element with the tag, attributes, text and tail of `node`, without children.
    fn copy_one(&mut self, node: Node) -> Node {
        let copy = self.element("");
        let source = self.data(node);
        let (tag, attrs, text, tail) =
            (source.tag.clone(), source.attrs.clone(), source.text.clone(), source.tail.clone());
        let data = self.data_mut(copy);
        data.tag = tag;
        data.attrs = attrs;
        data.text = text;
        data.tail = tail;
        copy
    }

    /// The element's tree as HTML-like markup, for tests and debugging.
    pub fn to_markup(&self, node: Node) -> String {
        let mut out = String::new();
        self.write(
            node,
            &mut out,
            false,
            |out, tag, attrs, empty| {
                out.push('<');
                out.push_str(tag);
                for (key, value) in attrs {
                    let _ = write!(out, " {key}=\"{}\"", value.replace('&', "&amp;").replace('"', "&quot;"));
                }
                out.push('>');
                empty
            },
            &|text| escape(text),
            false,
        );
        out
    }

    /// The element as XML, as libxml2 writes it: an element with no text and no children closes
    /// itself, its tail follows it.
    pub fn to_xml(&self, node: Node) -> String {
        let mut out = String::new();
        self.write(
            node,
            &mut out,
            true,
            |out, tag, attrs, empty| {
                out.push('<');
                out.push_str(tag);
                for (key, value) in attrs {
                    let _ = write!(out, " {key}=\"{}\"", escape_attribute(value));
                }
                out.push_str(if empty { "/>" } else { ">" });
                !empty
            },
            &escape_xml_text,
            true,
        );
        out
    }

    /// The element as libxml2 writes it with formatting on (lxml's `pretty_print`): each child
    /// element on its own line, indented two spaces a level (up to 30 levels), except inside an
    /// element holding text, whose content is written as it is. A text, even an empty one, keeps
    /// an element from closing itself. The element's tail is left out.
    pub fn to_pretty_xml(&self, node: Node) -> String {
        let indent = |out: &mut String, level: usize| out.push_str(&"  ".repeat(level.min(30)));
        let mut out = String::new();
        // An element to open (its level, whether its parent formats), or one to close (its level,
        // whether it formats its own content, whether its parent formats).
        enum Step {
            Open(Node, usize, bool),
            Close(Node, usize, bool, bool),
        }
        let mut stack = vec![Step::Open(node, 0, true)];
        while let Some(step) = stack.pop() {
            match step {
                Step::Open(current, level, format) => {
                    if format && level > 0 {
                        indent(&mut out, level);
                    }
                    out.push('<');
                    out.push_str(self.tag(current));
                    for (key, value) in self.attrs(current) {
                        let _ = write!(out, " {key}=\"{}\"", escape_attribute(value));
                    }
                    let children = self.children(current);
                    if self.text(current).is_none() && children.is_empty() {
                        out.push_str("/>");
                        if current != node {
                            if let Some(tail) = self.tail(current) {
                                out.push_str(&escape_xml_text(tail));
                            }
                            if format {
                                out.push('\n');
                            }
                        }
                        continue;
                    }
                    let formats = format
                        && self.text(current).is_none()
                        && children.iter().all(|child| self.tail(*child).is_none());
                    out.push('>');
                    if formats {
                        out.push('\n');
                    }
                    if let Some(text) = self.text(current) {
                        out.push_str(&escape_xml_text(text));
                    }
                    stack.push(Step::Close(current, level, formats, format));
                    for child in children.iter().rev() {
                        stack.push(Step::Open(*child, level + 1, formats));
                    }
                }
                Step::Close(current, level, formats, format) => {
                    if formats {
                        indent(&mut out, level);
                    }
                    out.push_str("</");
                    out.push_str(self.tag(current));
                    out.push('>');
                    if current != node {
                        if let Some(tail) = self.tail(current) {
                            out.push_str(&escape_xml_text(tail));
                        }
                        if format {
                            out.push('\n');
                        }
                    }
                }
            }
        }
        out
    }

    /// The tree written out: `open` writes a start tag and tells whether an end tag follows.
    fn write(
        &self,
        node: Node,
        out: &mut String,
        with_tail: bool,
        open: impl Fn(&mut String, &str, &[(String, String)], bool) -> bool,
        escape_text: &dyn Fn(&str) -> String,
        closes_empty: bool,
    ) {
        // An element to open, or one to close (with its tail when asked).
        let mut stack = vec![(node, false, with_tail)];
        while let Some((current, closing, tail)) = stack.pop() {
            if closing {
                out.push_str("</");
                out.push_str(self.tag(current));
                out.push('>');
                if tail && let Some(text) = self.tail(current) {
                    out.push_str(&escape_text(text));
                }
                continue;
            }
            let empty = self.text(current).is_none() && self.is_empty(current);
            let closes = open(out, self.tag(current), self.attrs(current), empty);
            if closes_empty && !closes {
                if tail && let Some(text) = self.tail(current) {
                    out.push_str(&escape_text(text));
                }
                continue;
            }
            if let Some(text) = self.text(current) {
                out.push_str(&escape_text(text));
            }
            stack.push((current, true, tail));
            for child in self.children(current).iter().rev() {
                stack.push((*child, false, true));
            }
        }
    }
}

/// Text as XML holds it.
fn escape_xml_text(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\r', "&#13;")
}

/// An attribute value as XML holds it.
fn escape_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\n', "&#10;")
        .replace('\r', "&#13;")
        .replace('\t', "&#9;")
}

/// An iteration over a tree that the loop body may change, as lxml iterates: the next match is
/// found when the current element is handed out (so renaming or moving what follows takes effect
/// from the match after), and each later step walks the tree as it is then, never past `top`.
pub struct LiveIter {
    top: Node,
    next: Option<Node>,
    tags: Option<Vec<String>>,
}

impl LiveIter {
    /// The descendants of `top` with one of `tags` (every element when `tags` is empty).
    pub fn descendants(dom: &Dom, top: Node, tags: &[&str]) -> LiveIter {
        let tags = (!tags.is_empty()).then(|| tags.iter().map(|tag| (*tag).to_owned()).collect());
        let mut iter = LiveIter { top, next: None, tags };
        iter.next = iter.following(dom, top);
        iter
    }

    /// `top` itself if it matches, then its matching descendants.
    pub fn with_self(dom: &Dom, top: Node, tags: &[&str]) -> LiveIter {
        let mut iter = LiveIter::descendants(dom, top, tags);
        if iter.matches(dom, top) {
            iter.next = Some(top);
        }
        iter
    }

    fn matches(&self, dom: &Dom, node: Node) -> bool {
        self.tags.as_ref().is_none_or(|tags| tags.iter().any(|tag| dom.is(node, tag)))
    }

    /// The first match after `from` in document order, its children first, within `top`.
    fn following(&self, dom: &Dom, from: Node) -> Option<Node> {
        let mut current = from;
        loop {
            current = self.successor(dom, current)?;
            if self.matches(dom, current) {
                return Some(current);
            }
        }
    }

    fn successor(&self, dom: &Dom, node: Node) -> Option<Node> {
        if let Some(first) = dom.first_child(node) {
            return Some(first);
        }
        let mut current = node;
        loop {
            if current == self.top {
                return None;
            }
            if let Some(next) = dom.next(current) {
                return Some(next);
            }
            current = dom.parent(current)?;
        }
    }

    /// The next element, finding the one after it now.
    pub fn next(&mut self, dom: &Dom) -> Option<Node> {
        let current = self.next?;
        self.next = self.following(dom, current);
        Some(current)
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests;
