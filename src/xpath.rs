//! XPath 1.0 over the element tree: the expressions the extraction uses and the ones sources give
//! (`prune_xpath`), compiled once. Location paths on every axis but namespace, predicates with
//! positions, unions, the comparisons, and the functions such expressions call, plus EXSLT's
//! `re:test` (a regular-expression search, `i` for case-insensitive).
//!
//! A tree's root element has a document node above it: `//x` and `/x` start there, from wherever
//! the expression is evaluated, as in any XPath engine.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;

use crate::pattern::Pattern;
use crate::tree::{Dom, Node};

/// A node of the XPath data model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    /// The document node above the tree whose root element this is.
    Document(Node),
    Element(Node),
    /// An attribute: its element and its index there.
    Attribute(Node, usize),
    /// A text node: the element's text (`None`) or the tail of its child.
    Text(Node, Option<Node>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Child,
    Descendant,
    DescendantOrSelf,
    Itself,
    Parent,
    Ancestor,
    AncestorOrSelf,
    FollowingSibling,
    PrecedingSibling,
    Following,
    Preceding,
    Attribute,
}

impl Axis {
    fn is_reverse(self) -> bool {
        matches!(self, Axis::Ancestor | Axis::AncestorOrSelf | Axis::PrecedingSibling | Axis::Preceding)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum NodeTest {
    /// `*` (or a prefix's `p:*`): any node of the axis's principal type.
    Any,
    Name(String),
    Node,
    Text,
    Comment,
}

#[derive(Debug)]
struct Step {
    axis: Axis,
    test: NodeTest,
    predicates: Vec<Expr>,
}

#[derive(Debug)]
enum Expr {
    Or(Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Compare(Box<Expr>, Op, Box<Expr>),
    Arithmetic(Box<Expr>, char, Box<Expr>),
    Negate(Box<Expr>),
    Union(Vec<Expr>),
    /// A location path: absolute or from the context node.
    Path {
        absolute: bool,
        steps: Vec<Step>,
    },
    /// A primary expression with predicates, then steps from what it gives.
    Filter {
        primary: Box<Expr>,
        predicates: Vec<Expr>,
        steps: Vec<Step>,
    },
    Literal(String),
    Number(f64),
    Call(Function, Vec<Expr>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug)]
enum Function {
    Last,
    Position,
    Count,
    LocalName,
    Name,
    String,
    Concat,
    StartsWith,
    Contains,
    SubstringBefore,
    SubstringAfter,
    Substring,
    StringLength,
    NormalizeSpace,
    Translate,
    Boolean,
    Not,
    True,
    False,
    Number,
    Sum,
    Floor,
    Ceiling,
    Round,
    /// EXSLT `re:test`, its pattern compiled when it is a literal.
    ReTest(Option<Pattern>),
}

/// A value an expression gives.
#[derive(Clone, Debug)]
pub enum Value {
    Nodes(Vec<Item>),
    String(String),
    Number(f64),
    Boolean(bool),
}

/// A compiled expression.
pub struct XPath {
    source: String,
    expr: Expr,
}

impl fmt::Debug for XPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "XPath({})", self.source)
    }
}

// ----- tokens -----

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Slash,
    DoubleSlash,
    LeftBracket,
    RightBracket,
    LeftParen,
    RightParen,
    At,
    Comma,
    DoubleColon,
    Dot,
    DoubleDot,
    Pipe,
    Plus,
    Minus,
    Star,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Literal(String),
    Number(f64),
    /// A name, possibly prefixed (`re:test`, `xlink:href`), or `p:*`.
    Name(String),
    /// `and`, `or`, `div`, `mod`, or `*` as multiplication.
    Operator(String),
}

fn is_name_start(ch: char) -> bool {
    ch.is_alphabetic() || ch == '_'
}

fn is_name_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.')
}

fn tokenize(source: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens: Vec<Token> = Vec::new();
    let mut index = 0;
    // Where `*` and names are operators: after a token that ends an operand.
    let operand_before = |tokens: &[Token]| {
        !matches!(
            tokens.last(),
            None | Some(
                Token::At
                    | Token::DoubleColon
                    | Token::LeftParen
                    | Token::LeftBracket
                    | Token::Comma
                    | Token::Slash
                    | Token::DoubleSlash
                    | Token::Pipe
                    | Token::Plus
                    | Token::Minus
                    | Token::Eq
                    | Token::Ne
                    | Token::Lt
                    | Token::Le
                    | Token::Gt
                    | Token::Ge
                    | Token::Operator(_)
            )
        )
    };
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        let next = chars.get(index + 1).copied();
        let token = match ch {
            '/' if next == Some('/') => {
                index += 1;
                Token::DoubleSlash
            }
            '/' => Token::Slash,
            '[' => Token::LeftBracket,
            ']' => Token::RightBracket,
            '(' => Token::LeftParen,
            ')' => Token::RightParen,
            '@' => Token::At,
            ',' => Token::Comma,
            '|' => Token::Pipe,
            '+' => Token::Plus,
            '-' => Token::Minus,
            '=' => Token::Eq,
            ':' if next == Some(':') => {
                index += 1;
                Token::DoubleColon
            }
            '!' if next == Some('=') => {
                index += 1;
                Token::Ne
            }
            '<' if next == Some('=') => {
                index += 1;
                Token::Le
            }
            '<' => Token::Lt,
            '>' if next == Some('=') => {
                index += 1;
                Token::Ge
            }
            '>' => Token::Gt,
            '*' => {
                if operand_before(&tokens) {
                    Token::Operator("*".to_owned())
                } else {
                    Token::Star
                }
            }
            '.' if next == Some('.') => {
                index += 1;
                Token::DoubleDot
            }
            '.' if !next.is_some_and(|ch| ch.is_ascii_digit()) => Token::Dot,
            '"' | '\'' => {
                let end = chars[index + 1..]
                    .iter()
                    .position(|other| *other == ch)
                    .ok_or_else(|| format!("unterminated literal in {source}"))?;
                let literal: String = chars[index + 1..index + 1 + end].iter().collect();
                index += end + 1;
                Token::Literal(literal)
            }
            _ if ch.is_ascii_digit() || ch == '.' => {
                let start = index;
                while index + 1 < chars.len() && (chars[index + 1].is_ascii_digit() || chars[index + 1] == '.') {
                    index += 1;
                }
                let text: String = chars[start..=index].iter().collect();
                Token::Number(text.parse().map_err(|_| format!("bad number {text} in {source}"))?)
            }
            _ if is_name_start(ch) => {
                let start = index;
                while index + 1 < chars.len() && is_name_char(chars[index + 1]) {
                    index += 1;
                }
                // A prefix: `p:name` or `p:*`, never `::`.
                if chars.get(index + 1) == Some(&':') && chars.get(index + 2) != Some(&':') {
                    if chars.get(index + 2) == Some(&'*') {
                        index += 2;
                    } else if chars.get(index + 2).is_some_and(|ch| is_name_start(*ch)) {
                        index += 2;
                        while index + 1 < chars.len() && is_name_char(chars[index + 1]) {
                            index += 1;
                        }
                    }
                }
                let name: String = chars[start..=index].iter().collect();
                if operand_before(&tokens) && matches!(name.as_str(), "and" | "or" | "div" | "mod") {
                    Token::Operator(name)
                } else {
                    Token::Name(name)
                }
            }
            _ => return Err(format!("unexpected {ch:?} in {source}")),
        };
        tokens.push(token);
        index += 1;
    }
    Ok(tokens)
}

// ----- parser -----

struct Parser<'a> {
    tokens: Vec<Token>,
    at: usize,
    source: &'a str,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn peek_at(&self, offset: usize) -> Option<&Token> {
        self.tokens.get(self.at + offset)
    }

    fn bump(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.at).cloned();
        self.at += 1;
        token
    }

    fn expect(&mut self, token: &Token) -> Result<(), String> {
        match self.bump() {
            Some(found) if found == *token => Ok(()),
            found => Err(format!("expected {token:?}, found {found:?} in {}", self.source)),
        }
    }

    fn is_operator(&self, name: &str) -> bool {
        matches!(self.peek(), Some(Token::Operator(found)) if found == name)
    }

    fn or_expr(&mut self) -> Result<Expr, String> {
        let mut left = self.and_expr()?;
        while self.is_operator("or") {
            self.bump();
            left = Expr::Or(Box::new(left), Box::new(self.and_expr()?));
        }
        Ok(left)
    }

    fn and_expr(&mut self) -> Result<Expr, String> {
        let mut left = self.equality()?;
        while self.is_operator("and") {
            self.bump();
            left = Expr::And(Box::new(left), Box::new(self.equality()?));
        }
        Ok(left)
    }

    fn equality(&mut self) -> Result<Expr, String> {
        let mut left = self.relational()?;
        loop {
            let op = match self.peek() {
                Some(Token::Eq) => Op::Eq,
                Some(Token::Ne) => Op::Ne,
                _ => return Ok(left),
            };
            self.bump();
            left = Expr::Compare(Box::new(left), op, Box::new(self.relational()?));
        }
    }

    fn relational(&mut self) -> Result<Expr, String> {
        let mut left = self.additive()?;
        loop {
            let op = match self.peek() {
                Some(Token::Lt) => Op::Lt,
                Some(Token::Le) => Op::Le,
                Some(Token::Gt) => Op::Gt,
                Some(Token::Ge) => Op::Ge,
                _ => return Ok(left),
            };
            self.bump();
            left = Expr::Compare(Box::new(left), op, Box::new(self.additive()?));
        }
    }

    fn additive(&mut self) -> Result<Expr, String> {
        let mut left = self.multiplicative()?;
        loop {
            let op = match self.peek() {
                Some(Token::Plus) => '+',
                Some(Token::Minus) => '-',
                _ => return Ok(left),
            };
            self.bump();
            left = Expr::Arithmetic(Box::new(left), op, Box::new(self.multiplicative()?));
        }
    }

    fn multiplicative(&mut self) -> Result<Expr, String> {
        let mut left = self.unary()?;
        loop {
            let op = match self.peek() {
                Some(Token::Operator(name)) if name == "*" => '*',
                Some(Token::Operator(name)) if name == "div" => '/',
                Some(Token::Operator(name)) if name == "mod" => '%',
                _ => return Ok(left),
            };
            self.bump();
            left = Expr::Arithmetic(Box::new(left), op, Box::new(self.unary()?));
        }
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.peek() == Some(&Token::Minus) {
            self.bump();
            return Ok(Expr::Negate(Box::new(self.unary()?)));
        }
        self.union()
    }

    fn union(&mut self) -> Result<Expr, String> {
        let first = self.path_expr()?;
        if self.peek() != Some(&Token::Pipe) {
            return Ok(first);
        }
        let mut parts = vec![first];
        while self.peek() == Some(&Token::Pipe) {
            self.bump();
            parts.push(self.path_expr()?);
        }
        Ok(Expr::Union(parts))
    }

    fn starts_primary(&self) -> bool {
        match self.peek() {
            Some(Token::LeftParen | Token::Literal(_) | Token::Number(_)) => true,
            Some(Token::Name(name)) => {
                self.peek_at(1) == Some(&Token::LeftParen)
                    && !matches!(name.as_str(), "node" | "text" | "comment" | "processing-instruction")
            }
            _ => false,
        }
    }

    fn path_expr(&mut self) -> Result<Expr, String> {
        if self.starts_primary() {
            let primary = self.primary()?;
            let mut predicates = Vec::new();
            while self.peek() == Some(&Token::LeftBracket) {
                predicates.push(self.predicate()?);
            }
            let mut steps = Vec::new();
            if matches!(self.peek(), Some(Token::Slash | Token::DoubleSlash)) {
                self.relative_steps(&mut steps)?;
            }
            if predicates.is_empty() && steps.is_empty() {
                return Ok(primary);
            }
            return Ok(Expr::Filter { primary: Box::new(primary), predicates, steps });
        }
        let mut steps = Vec::new();
        let absolute = matches!(self.peek(), Some(Token::Slash | Token::DoubleSlash));
        if self.peek() == Some(&Token::Slash) {
            self.bump();
            if self.starts_step() {
                self.step_into(&mut steps)?;
            }
        } else if self.peek() == Some(&Token::DoubleSlash) {
            self.bump();
            steps.push(Step { axis: Axis::DescendantOrSelf, test: NodeTest::Node, predicates: Vec::new() });
            self.step_into(&mut steps)?;
        } else {
            self.step_into(&mut steps)?;
        }
        self.relative_steps(&mut steps)?;
        Ok(Expr::Path { absolute, steps })
    }

    /// More steps, each after `/` or `//`.
    fn relative_steps(&mut self, steps: &mut Vec<Step>) -> Result<(), String> {
        loop {
            match self.peek() {
                Some(Token::Slash) => {
                    self.bump();
                    self.step_into(steps)?;
                }
                Some(Token::DoubleSlash) => {
                    self.bump();
                    steps.push(Step { axis: Axis::DescendantOrSelf, test: NodeTest::Node, predicates: Vec::new() });
                    self.step_into(steps)?;
                }
                _ => return Ok(()),
            }
        }
    }

    fn starts_step(&self) -> bool {
        matches!(self.peek(), Some(Token::Name(_) | Token::Star | Token::At | Token::Dot | Token::DoubleDot))
    }

    fn step_into(&mut self, steps: &mut Vec<Step>) -> Result<(), String> {
        let step = match self.peek() {
            Some(Token::Dot) => {
                self.bump();
                Step { axis: Axis::Itself, test: NodeTest::Node, predicates: Vec::new() }
            }
            Some(Token::DoubleDot) => {
                self.bump();
                Step { axis: Axis::Parent, test: NodeTest::Node, predicates: Vec::new() }
            }
            _ => {
                let axis = if self.peek() == Some(&Token::At) {
                    self.bump();
                    Axis::Attribute
                } else if let (Some(Token::Name(name)), Some(Token::DoubleColon)) = (self.peek(), self.peek_at(1)) {
                    let axis = match name.as_str() {
                        "child" => Axis::Child,
                        "descendant" => Axis::Descendant,
                        "descendant-or-self" => Axis::DescendantOrSelf,
                        "self" => Axis::Itself,
                        "parent" => Axis::Parent,
                        "ancestor" => Axis::Ancestor,
                        "ancestor-or-self" => Axis::AncestorOrSelf,
                        "following-sibling" => Axis::FollowingSibling,
                        "preceding-sibling" => Axis::PrecedingSibling,
                        "following" => Axis::Following,
                        "preceding" => Axis::Preceding,
                        "attribute" => Axis::Attribute,
                        other => return Err(format!("unsupported axis {other} in {}", self.source)),
                    };
                    self.bump();
                    self.bump();
                    axis
                } else {
                    Axis::Child
                };
                let test = match self.bump() {
                    Some(Token::Star) => NodeTest::Any,
                    Some(Token::Name(name)) if self.peek() == Some(&Token::LeftParen) => {
                        self.bump();
                        self.expect(&Token::RightParen)?;
                        match name.as_str() {
                            "node" => NodeTest::Node,
                            "text" => NodeTest::Text,
                            "comment" => NodeTest::Comment,
                            other => return Err(format!("unsupported node test {other}() in {}", self.source)),
                        }
                    }
                    Some(Token::Name(name)) if name.ends_with(":*") => NodeTest::Any,
                    Some(Token::Name(name)) => NodeTest::Name(name),
                    found => return Err(format!("expected a node test, found {found:?} in {}", self.source)),
                };
                let mut predicates = Vec::new();
                while self.peek() == Some(&Token::LeftBracket) {
                    predicates.push(self.predicate()?);
                }
                Step { axis, test, predicates }
            }
        };
        steps.push(step);
        Ok(())
    }

    fn predicate(&mut self) -> Result<Expr, String> {
        self.expect(&Token::LeftBracket)?;
        let expr = self.or_expr()?;
        self.expect(&Token::RightBracket)?;
        Ok(expr)
    }

    fn primary(&mut self) -> Result<Expr, String> {
        match self.bump() {
            Some(Token::LeftParen) => {
                let expr = self.or_expr()?;
                self.expect(&Token::RightParen)?;
                Ok(expr)
            }
            Some(Token::Literal(literal)) => Ok(Expr::Literal(literal)),
            Some(Token::Number(number)) => Ok(Expr::Number(number)),
            Some(Token::Name(name)) => {
                self.expect(&Token::LeftParen)?;
                let mut arguments = Vec::new();
                if self.peek() != Some(&Token::RightParen) {
                    arguments.push(self.or_expr()?);
                    while self.peek() == Some(&Token::Comma) {
                        self.bump();
                        arguments.push(self.or_expr()?);
                    }
                }
                self.expect(&Token::RightParen)?;
                let (function, accepted) = match name.as_str() {
                    "last" => (Function::Last, 0..=0),
                    "position" => (Function::Position, 0..=0),
                    "count" => (Function::Count, 1..=1),
                    "local-name" => (Function::LocalName, 0..=1),
                    "name" => (Function::Name, 0..=1),
                    "string" => (Function::String, 0..=1),
                    "concat" => (Function::Concat, 2..=usize::MAX),
                    "starts-with" => (Function::StartsWith, 2..=2),
                    "contains" => (Function::Contains, 2..=2),
                    "substring-before" => (Function::SubstringBefore, 2..=2),
                    "substring-after" => (Function::SubstringAfter, 2..=2),
                    "substring" => (Function::Substring, 2..=3),
                    "string-length" => (Function::StringLength, 0..=1),
                    "normalize-space" => (Function::NormalizeSpace, 0..=1),
                    "translate" => (Function::Translate, 3..=3),
                    "boolean" => (Function::Boolean, 1..=1),
                    "not" => (Function::Not, 1..=1),
                    "true" => (Function::True, 0..=0),
                    "false" => (Function::False, 0..=0),
                    "number" => (Function::Number, 0..=1),
                    "sum" => (Function::Sum, 1..=1),
                    "floor" => (Function::Floor, 1..=1),
                    "ceiling" => (Function::Ceiling, 1..=1),
                    "round" => (Function::Round, 1..=1),
                    "re:test" => {
                        let flags = match arguments.get(2) {
                            Some(Expr::Literal(flags)) => flags.clone(),
                            _ => String::new(),
                        };
                        let pattern = match arguments.get(1) {
                            Some(Expr::Literal(pattern)) => Some(Pattern::new(pattern, flags.contains('i'))?),
                            _ => None,
                        };
                        (Function::ReTest(pattern), 2..=3)
                    }
                    other => return Err(format!("unsupported function {other}() in {}", self.source)),
                };
                // libxml2 refuses a call with the wrong number of arguments when it runs it. A source's own
                // expression is checked here instead, before any page meets it.
                if !accepted.contains(&arguments.len()) {
                    return Err(format!("wrong number of arguments for {name}() in {}", self.source));
                }
                Ok(Expr::Call(function, arguments))
            }
            found => Err(format!("unexpected {found:?} in {}", self.source)),
        }
    }
}

impl XPath {
    /// Compile `source`; an error names what is not understood.
    pub fn new(source: &str) -> Result<XPath, String> {
        let mut parser = Parser { tokens: tokenize(source)?, at: 0, source };
        let expr = parser.or_expr()?;
        if parser.at != parser.tokens.len() {
            return Err(format!("unexpected {:?} in {source}", parser.peek()));
        }
        Ok(XPath { source: source.to_owned(), expr })
    }

    /// For the crate's own expressions, which are known to compile.
    pub fn compiled(source: &str) -> XPath {
        XPath::new(source).unwrap_or_else(|error| panic!("{error}"))
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// The value of the expression with `context` as the context node.
    pub fn evaluate(&self, dom: &Dom, context: Node) -> Value {
        let mut evaluator = Evaluator { dom, order: HashMap::new() };
        evaluator.eval(&self.expr, Item::Element(context), 1, 1)
    }

    /// The elements the expression selects, in document order.
    pub fn select(&self, dom: &Dom, context: Node) -> Vec<Node> {
        match self.evaluate(dom, context) {
            Value::Nodes(items) => items
                .into_iter()
                .filter_map(|item| match item {
                    Item::Element(node) => Some(node),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The string values of the nodes the expression selects (attribute values, texts).
    pub fn strings(&self, dom: &Dom, context: Node) -> Vec<String> {
        match self.evaluate(dom, context) {
            Value::Nodes(items) => {
                let evaluator = Evaluator { dom, order: HashMap::new() };
                items.into_iter().map(|item| evaluator.string_value(item)).collect()
            }
            Value::String(text) => vec![text],
            _ => Vec::new(),
        }
    }
}

// ----- evaluation -----

struct Evaluator<'a> {
    dom: &'a Dom,
    /// Document order of the elements met, by tree root (filled on first use): an element's position, by its
    /// number in the `Dom`.
    order: HashMap<Node, Vec<u32>>,
}

/// A string as an XPath number: optional spaces, an optional minus, digits with an optional
/// fraction; NaN for anything else.
fn number_of(text: &str) -> f64 {
    let trimmed = text.trim_matches(is_xml_space);
    let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let valid = (!whole.is_empty() || !fraction.is_empty())
        && whole.chars().all(|ch| ch.is_ascii_digit())
        && fraction.chars().all(|ch| ch.is_ascii_digit());
    if valid { trimmed.parse().unwrap_or(f64::NAN) } else { f64::NAN }
}

fn number_string(number: f64) -> String {
    if number.is_nan() {
        "NaN".to_owned()
    } else if number.is_infinite() {
        if number > 0.0 { "Infinity".to_owned() } else { "-Infinity".to_owned() }
    } else if number == number.trunc() && number.abs() < 1e15 {
        format!("{}", number as i64)
    } else {
        format!("{number}")
    }
}

/// XPath's whitespace (space, tab, newline, carriage return).
fn is_xml_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r')
}

impl<'a> Evaluator<'a> {
    /// The string value of an expression; a literal and an element's attribute (`@name`) are read in place.
    fn string_of<'x>(&mut self, expr: &'x Expr, context: Item, position: usize, size: usize) -> Cow<'x, str>
    where
        'a: 'x,
    {
        match expr {
            Expr::Literal(text) => Cow::Borrowed(text),
            Expr::Path { absolute: false, steps } => match (attribute_name(steps), context) {
                (Some(name), Item::Element(node)) => Cow::Borrowed(self.dom.get(node, name).unwrap_or("")),
                (Some(_), _) => Cow::Borrowed(""),
                (None, _) => {
                    let value = self.eval(expr, context, position, size);
                    Cow::Owned(self.string(value))
                }
            },
            _ => {
                let value = self.eval(expr, context, position, size);
                Cow::Owned(self.string(value))
            }
        }
    }

    /// The string value of a function's argument; the context node's when the function was given none.
    fn argument_string<'x>(
        &mut self,
        arguments: &'x [Expr],
        index: usize,
        context: Item,
        position: usize,
        size: usize,
    ) -> Cow<'x, str>
    where
        'a: 'x,
    {
        match arguments.get(index) {
            Some(argument) => self.string_of(argument, context, position, size),
            None => Cow::Owned(self.string_value(context)),
        }
    }

    /// The boolean value of an expression that cannot be a number, worked out without building its value where
    /// its shape allows: the tests extraction expressions make on every candidate node.
    fn truth(&mut self, expr: &Expr, context: Item, position: usize, size: usize) -> bool {
        match expr {
            Expr::Or(left, right) => {
                self.truth(left, context, position, size) || self.truth(right, context, position, size)
            }
            Expr::And(left, right) => {
                self.truth(left, context, position, size) && self.truth(right, context, position, size)
            }
            Expr::Call(Function::Contains, arguments) => {
                let text = self.string_of(&arguments[0], context, position, size);
                let part = self.string_of(&arguments[1], context, position, size);
                text.contains(&*part)
            }
            Expr::Call(Function::StartsWith, arguments) => {
                let text = self.string_of(&arguments[0], context, position, size);
                let prefix = self.string_of(&arguments[1], context, position, size);
                text.starts_with(&*prefix)
            }
            Expr::Call(Function::Not, arguments) if !is_numeric(&arguments[0]) => {
                !self.truth(&arguments[0], context, position, size)
            }
            Expr::Call(Function::Boolean, arguments) if !is_numeric(&arguments[0]) => {
                self.truth(&arguments[0], context, position, size)
            }
            Expr::Call(Function::True, _) => true,
            Expr::Call(Function::False, _) => false,
            Expr::Path { absolute: false, steps } if steps.len() == 1 && steps[0].predicates.is_empty() => {
                let step = &steps[0];
                match (step.axis, &step.test, context) {
                    (Axis::Itself, NodeTest::Name(name), Item::Element(node)) => self.dom.tag(node) == name,
                    (Axis::Itself, NodeTest::Name(_), _) => false,
                    (Axis::Attribute, NodeTest::Name(name), Item::Element(node)) => self.dom.get(node, name).is_some(),
                    (Axis::Attribute, NodeTest::Any, Item::Element(node)) => !self.dom.attrs(node).is_empty(),
                    (Axis::Attribute, NodeTest::Name(_) | NodeTest::Any, _) => false,
                    (Axis::Child, NodeTest::Name(name), Item::Element(node)) => {
                        self.dom.children(node).iter().any(|child| self.dom.tag(*child) == name)
                    }
                    _ => {
                        let value = self.eval(expr, context, position, size);
                        self.boolean(value)
                    }
                }
            }
            Expr::Compare(left, op @ (Op::Eq | Op::Ne), right) => {
                match (self.simple_string(left, context), self.simple_string(right, context)) {
                    // A node-set with no node compares false, whatever the operator.
                    (Some(left), Some(right)) => match (left, right) {
                        (Some(left), Some(right)) => (left == right) == (*op == Op::Eq),
                        _ => false,
                    },
                    _ => {
                        let value = self.eval(expr, context, position, size);
                        self.boolean(value)
                    }
                }
            }
            _ => {
                let value = self.eval(expr, context, position, size);
                self.boolean(value)
            }
        }
    }

    /// A literal's text, or an element's attribute (`@name`: None when the element has none, an empty node-set);
    /// None for any other expression.
    fn simple_string<'x>(&self, expr: &'x Expr, context: Item) -> Option<Option<&'x str>>
    where
        'a: 'x,
    {
        match expr {
            Expr::Literal(text) => Some(Some(text)),
            Expr::Path { absolute: false, steps } => {
                let name = attribute_name(steps)?;
                Some(match context {
                    Item::Element(node) => self.dom.get(node, name),
                    _ => None,
                })
            }
            _ => None,
        }
    }

    fn eval(&mut self, expr: &Expr, context: Item, position: usize, size: usize) -> Value {
        match expr {
            Expr::Or(left, right) => {
                let left = self.eval(left, context, position, size);
                if self.boolean(left) {
                    return Value::Boolean(true);
                }
                let right = self.eval(right, context, position, size);
                Value::Boolean(self.boolean(right))
            }
            Expr::And(left, right) => {
                let left = self.eval(left, context, position, size);
                if !self.boolean(left) {
                    return Value::Boolean(false);
                }
                let right = self.eval(right, context, position, size);
                Value::Boolean(self.boolean(right))
            }
            Expr::Compare(left, op, right) => {
                let left = self.eval(left, context, position, size);
                let right = self.eval(right, context, position, size);
                Value::Boolean(self.compare(&left, *op, &right))
            }
            Expr::Arithmetic(left, op, right) => {
                let left = self.eval(left, context, position, size);
                let left = self.number(left);
                let right = self.eval(right, context, position, size);
                let right = self.number(right);
                Value::Number(match op {
                    '+' => left + right,
                    '-' => left - right,
                    '*' => left * right,
                    '/' => left / right,
                    _ => left % right,
                })
            }
            Expr::Negate(inner) => {
                let value = self.eval(inner, context, position, size);
                Value::Number(-self.number(value))
            }
            Expr::Union(parts) => {
                let mut items = Vec::new();
                for part in parts {
                    if let Value::Nodes(found) = self.eval(part, context, position, size) {
                        items.extend(found);
                    }
                }
                Value::Nodes(self.in_document_order(items))
            }
            Expr::Path { absolute, steps } => {
                let start = if *absolute { Item::Document(self.root_of(context)) } else { context };
                Value::Nodes(self.apply_steps(vec![start], steps))
            }
            Expr::Filter { primary, predicates, steps } => {
                let Value::Nodes(mut items) = self.eval(primary, context, position, size) else {
                    return self.eval(primary, context, position, size);
                };
                for predicate in predicates {
                    items = self.filter(items, predicate);
                }
                Value::Nodes(if steps.is_empty() { items } else { self.apply_steps(items, steps) })
            }
            Expr::Literal(literal) => Value::String(literal.clone()),
            Expr::Number(number) => Value::Number(*number),
            Expr::Call(function, arguments) => self.call(function, arguments, context, position, size),
        }
    }

    fn root_of(&self, item: Item) -> Node {
        match item {
            Item::Document(root) => root,
            Item::Element(node) | Item::Attribute(node, _) | Item::Text(node, _) => self.dom.root(node),
        }
    }

    fn apply_steps(&mut self, mut items: Vec<Item>, steps: &[Step]) -> Vec<Item> {
        let mut index = 0;
        while index < steps.len() {
            let step = &steps[index];
            // descendant-or-self::node()/child::x is descendant::x when x's predicates are not
            // about positions: the same nodes without visiting each one's children apart.
            if step.axis == Axis::DescendantOrSelf
                && step.test == NodeTest::Node
                && step.predicates.is_empty()
                && let Some(next) = steps.get(index + 1)
                && next.axis == Axis::Child
                && !next.predicates.iter().any(is_positional)
            {
                items = self.step(&items, Axis::Descendant, &next.test, &next.predicates);
                index += 2;
                continue;
            }
            items = self.step(&items, step.axis, &step.test, &step.predicates);
            index += 1;
        }
        items
    }

    fn step(&mut self, contexts: &[Item], axis: Axis, test: &NodeTest, predicates: &[Expr]) -> Vec<Item> {
        let mut found = Vec::new();
        for context in contexts {
            let texts = matches!(test, NodeTest::Text | NodeTest::Node);
            let mut candidates: Vec<Item> = self
                .axis_items(*context, axis, texts)
                .into_iter()
                .filter(|item| self.passes(*item, axis, test))
                .collect();
            for predicate in predicates {
                candidates = self.filter(candidates, predicate);
            }
            found.extend(candidates);
        }
        let texts = matches!(test, NodeTest::Text | NodeTest::Node);
        if contexts.len() > 1
            || axis.is_reverse()
            || !matches!(axis, Axis::Child | Axis::Descendant | Axis::Attribute)
            || (texts && axis == Axis::Descendant)
        {
            self.in_document_order(found)
        } else {
            found
        }
    }

    /// The items for which `predicate` holds, positions counted in the list's order.
    fn filter(&mut self, items: Vec<Item>, predicate: &Expr) -> Vec<Item> {
        let size = items.len();
        let numeric = is_numeric(predicate);
        let mut kept = Vec::with_capacity(size);
        for (index, item) in items.into_iter().enumerate() {
            // A number is a position; any other value is a truth.
            let holds = if numeric {
                match self.eval(predicate, item, index + 1, size) {
                    Value::Number(number) => number == (index + 1) as f64,
                    other => self.boolean(other),
                }
            } else {
                self.truth(predicate, item, index + 1, size)
            };
            if holds {
                kept.push(item);
            }
        }
        kept
    }

    fn passes(&self, item: Item, axis: Axis, test: &NodeTest) -> bool {
        match test {
            NodeTest::Node => true,
            NodeTest::Text => matches!(item, Item::Text(..)),
            NodeTest::Comment => false,
            NodeTest::Any => match axis {
                Axis::Attribute => matches!(item, Item::Attribute(..)),
                _ => matches!(item, Item::Element(_)),
            },
            NodeTest::Name(name) => match item {
                Item::Element(node) => axis != Axis::Attribute && self.dom.tag(node) == name,
                Item::Attribute(node, index) => {
                    axis == Axis::Attribute && self.dom.attrs(node).get(index).is_some_and(|(key, _)| key == name)
                }
                _ => false,
            },
        }
    }

    /// The axis's items from `context`, in the axis's own order.
    fn axis_items(&self, context: Item, axis: Axis, texts: bool) -> Vec<Item> {
        let dom = self.dom;
        let elements = |nodes: Vec<Node>| nodes.into_iter().map(Item::Element).collect::<Vec<_>>();
        match context {
            Item::Document(root) => match axis {
                Axis::Child => vec![Item::Element(root)],
                Axis::Descendant | Axis::DescendantOrSelf => {
                    let mut items = if axis == Axis::DescendantOrSelf { vec![context] } else { Vec::new() };
                    items.push(Item::Element(root));
                    items.extend(self.axis_items(Item::Element(root), Axis::Descendant, texts));
                    items
                }
                Axis::Itself | Axis::AncestorOrSelf => vec![context],
                _ => Vec::new(),
            },
            Item::Element(node) => match axis {
                Axis::Child => {
                    if texts {
                        self.children_with_texts(node)
                    } else {
                        elements(dom.children(node).to_vec())
                    }
                }
                Axis::Descendant => {
                    let all = dom.iter(node);
                    let descendants = &all[1..];
                    if !texts {
                        return descendants.iter().copied().map(Item::Element).collect();
                    }
                    // Tails sit after their element's subtree: the step puts these in document order.
                    let mut items = Vec::new();
                    if dom.text(node).is_some() {
                        items.push(Item::Text(node, None));
                    }
                    for &descendant in descendants {
                        items.push(Item::Element(descendant));
                        if dom.text(descendant).is_some() {
                            items.push(Item::Text(descendant, None));
                        }
                        if dom.tail(descendant).is_some() {
                            let parent = dom.parent(descendant).expect("a descendant has a parent");
                            items.push(Item::Text(parent, Some(descendant)));
                        }
                    }
                    items
                }
                Axis::DescendantOrSelf => {
                    let mut items = vec![context];
                    items.extend(self.axis_items(context, Axis::Descendant, texts));
                    items
                }
                Axis::Itself => vec![context],
                Axis::Parent => match dom.parent(node) {
                    Some(parent) => vec![Item::Element(parent)],
                    None => vec![Item::Document(node)],
                },
                Axis::Ancestor | Axis::AncestorOrSelf => {
                    let mut items = if axis == Axis::AncestorOrSelf { vec![context] } else { Vec::new() };
                    let ancestors = dom.ancestors(node);
                    let root = ancestors.last().copied().unwrap_or(node);
                    items.extend(elements(ancestors));
                    items.push(Item::Document(root));
                    items
                }
                Axis::FollowingSibling | Axis::PrecedingSibling | Axis::Following | Axis::Preceding if texts => {
                    self.ordered_axis_with_texts(context, axis)
                }
                Axis::FollowingSibling => elements(dom.following_siblings(node)),
                Axis::PrecedingSibling => elements(dom.preceding_siblings(node)),
                Axis::Following => {
                    let mut items = Vec::new();
                    let mut current = node;
                    loop {
                        for sibling in dom.following_siblings(current) {
                            items.extend(dom.iter(sibling).into_iter().map(Item::Element));
                        }
                        match dom.parent(current) {
                            Some(parent) => current = parent,
                            None => break,
                        }
                    }
                    items
                }
                Axis::Preceding => {
                    // Every element before this one in document order, not its ancestors; nearest first.
                    let root = dom.root(node);
                    let ancestors = dom.ancestors(node);
                    let mut items = Vec::new();
                    for candidate in dom.iter(root) {
                        if candidate == node {
                            break;
                        }
                        if !ancestors.contains(&candidate) {
                            items.push(Item::Element(candidate));
                        }
                    }
                    items.reverse();
                    items
                }
                Axis::Attribute => (0..dom.attrs(node).len()).map(|index| Item::Attribute(node, index)).collect(),
            },
            Item::Text(..)
                if matches!(
                    axis,
                    Axis::FollowingSibling | Axis::PrecedingSibling | Axis::Following | Axis::Preceding
                ) =>
            {
                self.ordered_axis_with_texts(context, axis)
            }
            Item::Attribute(node, _) | Item::Text(node, _) => match axis {
                Axis::Itself => vec![context],
                Axis::Parent => vec![Item::Element(node)],
                Axis::Ancestor | Axis::AncestorOrSelf => {
                    let mut items = if axis == Axis::AncestorOrSelf { vec![context] } else { Vec::new() };
                    items.push(Item::Element(node));
                    items.extend(self.axis_items(Item::Element(node), Axis::Ancestor, false));
                    items
                }
                _ => Vec::new(),
            },
        }
    }

    /// The sibling, following or preceding items of an element or a text node, text nodes
    /// included, in the axis's order: document order forward, nearest first backward.
    fn ordered_axis_with_texts(&self, context: Item, axis: Axis) -> Vec<Item> {
        let dom = self.dom;
        let (list, skip_inside) = match axis {
            Axis::FollowingSibling | Axis::PrecedingSibling => {
                let parent = match context {
                    Item::Element(node) => dom.parent(node),
                    Item::Text(parent, _) => Some(parent),
                    _ => None,
                };
                let Some(parent) = parent else { return Vec::new() };
                (self.children_with_texts(parent), false)
            }
            _ => {
                let root = match context {
                    Item::Element(node) | Item::Text(node, _) => dom.root(node),
                    _ => return Vec::new(),
                };
                (self.document_items(root), true)
            }
        };
        let Some(position) = list.iter().position(|item| *item == context) else { return Vec::new() };
        let context_node = match context {
            Item::Element(node) => Some(node),
            _ => None,
        };
        match axis {
            Axis::FollowingSibling | Axis::Following => list[position + 1..]
                .iter()
                .copied()
                // The context's own subtree is not after it.
                .skip_while(|item| skip_inside && context_node.is_some_and(|node| self.within(*item, node)))
                .collect(),
            _ => {
                let ancestors: Vec<Node> = match context {
                    Item::Element(node) => dom.ancestors(node),
                    Item::Text(parent, _) => {
                        let mut ancestors = vec![parent];
                        ancestors.extend(dom.ancestors(parent));
                        ancestors
                    }
                    _ => Vec::new(),
                };
                list[..position]
                    .iter()
                    .rev()
                    .copied()
                    .filter(|item| !(skip_inside && matches!(item, Item::Element(node) if ancestors.contains(node))))
                    .collect()
            }
        }
    }

    /// Whether an item lies inside the element's subtree (the element itself not).
    fn within(&self, item: Item, node: Node) -> bool {
        let dom = self.dom;
        match item {
            Item::Element(other) => other != node && dom.contains(node, other),
            Item::Text(parent, None) => parent == node || dom.contains(node, parent),
            Item::Text(_, Some(child)) => child != node && dom.contains(node, child),
            _ => false,
        }
    }

    /// The tree's elements and text nodes in document order: an element, its text, then each
    /// child's items followed by the child's tail.
    fn document_items(&self, root: Node) -> Vec<Item> {
        let dom = self.dom;
        let mut items = vec![Item::Element(root)];
        if dom.text(root).is_some() {
            items.push(Item::Text(root, None));
        }
        let mut stack: Vec<(Node, usize)> = vec![(root, 0)];
        while let Some(&(node, index)) = stack.last() {
            let children = dom.children(node);
            if let Some(&child) = children.get(index) {
                stack.last_mut().expect("a frame").1 += 1;
                items.push(Item::Element(child));
                if dom.text(child).is_some() {
                    items.push(Item::Text(child, None));
                }
                stack.push((child, 0));
            } else {
                stack.pop();
                if let Some(&(parent, _)) = stack.last()
                    && dom.tail(node).is_some()
                {
                    items.push(Item::Text(parent, Some(node)));
                }
            }
        }
        items
    }

    fn children_with_texts(&self, node: Node) -> Vec<Item> {
        let dom = self.dom;
        let mut items = Vec::new();
        if dom.text(node).is_some() {
            items.push(Item::Text(node, None));
        }
        for child in dom.children(node) {
            items.push(Item::Element(*child));
            if dom.tail(*child).is_some() {
                items.push(Item::Text(node, Some(*child)));
            }
        }
        items
    }

    /// The position of an element in its tree's document order.
    fn order_of(&mut self, node: Node) -> usize {
        let root = self.dom.root(node);
        let dom = self.dom;
        let positions = self.order.entry(root).or_insert_with(|| {
            let nodes = dom.iter(root);
            let size = nodes.iter().map(|node| node.id() as usize + 1).max().unwrap_or(0);
            let mut positions = vec![u32::MAX; size];
            for (index, node) in nodes.into_iter().enumerate() {
                positions[node.id() as usize] = index as u32;
            }
            positions
        });
        positions[node.id() as usize] as usize
    }

    /// A sort key: the tree, then the position, then where in the element the item sits.
    fn key(&mut self, item: Item) -> (u32, usize, usize, usize) {
        match item {
            Item::Document(root) => (self.root_index(root), 0, 0, 0),
            Item::Element(node) => (self.root_index(node), self.order_of(node) + 1, 0, 0),
            Item::Attribute(node, index) => (self.root_index(node), self.order_of(node) + 1, 1, index),
            Item::Text(node, None) => (self.root_index(node), self.order_of(node) + 1, 2, 0),
            Item::Text(_, Some(child)) => {
                // After the child's whole subtree: just before the next element in document order.
                let mut last = child;
                while let Some(&deepest) = self.dom.children(last).last() {
                    last = deepest;
                }
                (self.root_index(child), self.order_of(last) + 1, 3, 0)
            }
        }
    }

    fn root_index(&self, node: Node) -> u32 {
        self.dom.root(node).id()
    }

    fn in_document_order(&mut self, items: Vec<Item>) -> Vec<Item> {
        let mut keyed: Vec<((u32, usize, usize, usize), Item)> =
            items.into_iter().map(|item| (self.key(item), item)).collect();
        keyed.sort_by_key(|(key, _)| *key);
        keyed.dedup_by(|a, b| a.1 == b.1);
        keyed.into_iter().map(|(_, item)| item).collect()
    }

    // ----- values -----

    fn string_value(&self, item: Item) -> String {
        match item {
            Item::Document(root) => self.dom.text_content(root),
            Item::Element(node) => self.dom.text_content(node),
            Item::Attribute(node, index) => self.dom.attrs(node)[index].1.clone(),
            Item::Text(node, None) => self.dom.text_or_empty(node).to_owned(),
            Item::Text(_, Some(child)) => self.dom.tail_or_empty(child).to_owned(),
        }
    }

    fn string(&self, value: Value) -> String {
        match value {
            Value::String(text) => text,
            Value::Number(number) => number_string(number),
            Value::Boolean(flag) => flag.to_string(),
            Value::Nodes(items) => items.first().map(|item| self.string_value(*item)).unwrap_or_default(),
        }
    }

    fn number(&self, value: Value) -> f64 {
        match value {
            Value::Number(number) => number,
            Value::Boolean(flag) => f64::from(u8::from(flag)),
            other => number_of(&self.string(other)),
        }
    }

    fn boolean(&self, value: Value) -> bool {
        match value {
            Value::Boolean(flag) => flag,
            Value::Number(number) => number != 0.0 && !number.is_nan(),
            Value::String(text) => !text.is_empty(),
            Value::Nodes(items) => !items.is_empty(),
        }
    }

    fn compare(&self, left: &Value, op: Op, right: &Value) -> bool {
        match (left, right) {
            (Value::Nodes(lefts), Value::Nodes(rights)) => {
                let rights: Vec<String> = rights.iter().map(|item| self.string_value(*item)).collect();
                lefts.iter().any(|item| {
                    let left = self.string_value(*item);
                    rights
                        .iter()
                        .any(|right| self.atomic(&Value::String(left.clone()), op, &Value::String(right.clone())))
                })
            }
            (Value::Nodes(items), other) => {
                if let Value::Boolean(_) = other {
                    let flag = !items.is_empty();
                    return self.atomic(&Value::Boolean(flag), op, other);
                }
                items.iter().any(|item| {
                    let text = self.string_value(*item);
                    self.atomic(&Value::String(text), op, other)
                })
            }
            (other, Value::Nodes(items)) => {
                if let Value::Boolean(_) = other {
                    let flag = !items.is_empty();
                    return self.atomic(other, op, &Value::Boolean(flag));
                }
                items.iter().any(|item| {
                    let text = self.string_value(*item);
                    self.atomic(other, op, &Value::String(text))
                })
            }
            _ => self.atomic(left, op, right),
        }
    }

    fn atomic(&self, left: &Value, op: Op, right: &Value) -> bool {
        match op {
            Op::Eq | Op::Ne => {
                let equal = match (left, right) {
                    (Value::Boolean(_), _) | (_, Value::Boolean(_)) => {
                        self.boolean(left.clone()) == self.boolean(right.clone())
                    }
                    (Value::Number(_), _) | (_, Value::Number(_)) => {
                        self.number(left.clone()) == self.number(right.clone())
                    }
                    _ => self.string(left.clone()) == self.string(right.clone()),
                };
                equal == (op == Op::Eq)
            }
            _ => {
                let (left, right) = (self.number(left.clone()), self.number(right.clone()));
                match op {
                    Op::Lt => left < right,
                    Op::Le => left <= right,
                    Op::Gt => left > right,
                    _ => left >= right,
                }
            }
        }
    }

    fn call(&mut self, function: &Function, arguments: &[Expr], context: Item, position: usize, size: usize) -> Value {
        let argument = |evaluator: &mut Self, index: usize| -> Value {
            evaluator.eval(&arguments[index], context, position, size)
        };
        let string_argument = |evaluator: &mut Self, index: usize| -> String {
            if index < arguments.len() {
                let value = evaluator.eval(&arguments[index], context, position, size);
                evaluator.string(value)
            } else {
                evaluator.string_value(context)
            }
        };
        match function {
            Function::Last => Value::Number(size as f64),
            Function::Position => Value::Number(position as f64),
            Function::Count => match argument(self, 0) {
                Value::Nodes(items) => Value::Number(items.len() as f64),
                _ => Value::Number(0.0),
            },
            Function::LocalName | Function::Name => {
                let item = if arguments.is_empty() {
                    Some(context)
                } else {
                    match argument(self, 0) {
                        Value::Nodes(items) => items.first().copied(),
                        _ => None,
                    }
                };
                Value::String(match item {
                    Some(Item::Element(node)) => self.dom.tag(node).to_owned(),
                    Some(Item::Attribute(node, index)) => self.dom.attrs(node)[index].0.clone(),
                    _ => String::new(),
                })
            }
            Function::String => Value::String(string_argument(self, 0)),
            Function::Concat => {
                let mut out = String::new();
                for index in 0..arguments.len() {
                    out.push_str(&string_argument(self, index));
                }
                Value::String(out)
            }
            Function::StartsWith => {
                let text = self.argument_string(arguments, 0, context, position, size);
                let prefix = self.argument_string(arguments, 1, context, position, size);
                Value::Boolean(text.starts_with(&*prefix))
            }
            Function::Contains => {
                let text = self.argument_string(arguments, 0, context, position, size);
                let part = self.argument_string(arguments, 1, context, position, size);
                Value::Boolean(text.contains(&*part))
            }
            Function::SubstringBefore => {
                let text = self.argument_string(arguments, 0, context, position, size);
                let part = self.argument_string(arguments, 1, context, position, size);
                Value::String(text.find(&*part).map(|at| text[..at].to_owned()).unwrap_or_default())
            }
            Function::SubstringAfter => {
                let text = self.argument_string(arguments, 0, context, position, size);
                let part = self.argument_string(arguments, 1, context, position, size);
                Value::String(text.find(&*part).map(|at| text[at + part.len()..].to_owned()).unwrap_or_default())
            }
            Function::Substring => {
                let text: Vec<char> = string_argument(self, 0).chars().collect();
                let start = {
                    let value = argument(self, 1);
                    self.number(value).round()
                };
                let end = if arguments.len() > 2 {
                    let value = argument(self, 2);
                    start + self.number(value).round()
                } else {
                    f64::INFINITY
                };
                let out: String = text
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| {
                        let place = (*index + 1) as f64;
                        place >= start && place < end
                    })
                    .map(|(_, ch)| *ch)
                    .collect();
                Value::String(out)
            }
            Function::StringLength => {
                Value::Number(self.argument_string(arguments, 0, context, position, size).chars().count() as f64)
            }
            Function::NormalizeSpace => {
                let text = self.argument_string(arguments, 0, context, position, size);
                Value::String(text.split(is_xml_space).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" "))
            }
            Function::Translate => {
                let text = self.argument_string(arguments, 0, context, position, size);
                let from: Vec<char> = self.argument_string(arguments, 1, context, position, size).chars().collect();
                let to: Vec<char> = self.argument_string(arguments, 2, context, position, size).chars().collect();
                let out: String = text
                    .chars()
                    .filter_map(|ch| match from.iter().position(|other| *other == ch) {
                        Some(index) => to.get(index).copied(),
                        None => Some(ch),
                    })
                    .collect();
                Value::String(out)
            }
            Function::Boolean => {
                let value = argument(self, 0);
                Value::Boolean(self.boolean(value))
            }
            Function::Not => {
                let value = argument(self, 0);
                Value::Boolean(!self.boolean(value))
            }
            Function::True => Value::Boolean(true),
            Function::False => Value::Boolean(false),
            Function::Number => {
                let value =
                    if arguments.is_empty() { Value::String(self.string_value(context)) } else { argument(self, 0) };
                Value::Number(self.number(value))
            }
            Function::Sum => match argument(self, 0) {
                Value::Nodes(items) => {
                    Value::Number(items.iter().map(|item| number_of(&self.string_value(*item))).sum())
                }
                _ => Value::Number(f64::NAN),
            },
            Function::Floor => {
                let value = argument(self, 0);
                Value::Number(self.number(value).floor())
            }
            Function::Ceiling => {
                let value = argument(self, 0);
                Value::Number(self.number(value).ceil())
            }
            Function::Round => {
                let value = argument(self, 0);
                Value::Number((self.number(value) + 0.5).floor())
            }
            Function::ReTest(pattern) => {
                let text = self.argument_string(arguments, 0, context, position, size);
                match pattern {
                    Some(pattern) => Value::Boolean(pattern.is_match(&text)),
                    None => {
                        let source = string_argument(self, 1);
                        let flags = if arguments.len() > 2 { string_argument(self, 2) } else { String::new() };
                        Value::Boolean(
                            Pattern::new(&source, flags.contains('i')).is_ok_and(|found| found.is_match(&text)),
                        )
                    }
                }
            }
        }
    }
}

/// The attribute name of a relative path that is one attribute step (`@name`), with no predicate.
fn attribute_name(steps: &[Step]) -> Option<&str> {
    match steps {
        [Step { axis: Axis::Attribute, test: NodeTest::Name(name), predicates }] if predicates.is_empty() => Some(name),
        _ => None,
    }
}

/// Whether an expression can give a number (a predicate's number is a position): numbers, arithmetic, and the
/// functions that count or compute.
fn is_numeric(expr: &Expr) -> bool {
    match expr {
        Expr::Number(_) | Expr::Arithmetic(..) | Expr::Negate(_) => true,
        Expr::Call(function, _) => matches!(
            function,
            Function::Last
                | Function::Position
                | Function::Count
                | Function::StringLength
                | Function::Number
                | Function::Sum
                | Function::Floor
                | Function::Ceiling
                | Function::Round
        ),
        Expr::Filter { primary, .. } => is_numeric(primary),
        _ => false,
    }
}

/// Whether a predicate depends on the position of the node it is tested on: a number (`[1]`,
/// `[count(x)]`), or an expression calling position() or last() outside a nested path.
fn is_positional(expr: &Expr) -> bool {
    matches!(expr, Expr::Number(_) | Expr::Arithmetic(..) | Expr::Negate(_))
        || matches!(expr, Expr::Call(Function::Count | Function::Number | Function::Sum | Function::StringLength, _))
        || mentions_position(expr)
}

fn mentions_position(expr: &Expr) -> bool {
    match expr {
        Expr::Call(Function::Position | Function::Last, _) => true,
        Expr::Call(_, arguments) => arguments.iter().any(mentions_position),
        Expr::Or(left, right)
        | Expr::And(left, right)
        | Expr::Compare(left, _, right)
        | Expr::Arithmetic(left, _, right) => mentions_position(left) || mentions_position(right),
        Expr::Negate(inner) => mentions_position(inner),
        Expr::Union(parts) => parts.iter().any(mentions_position),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
