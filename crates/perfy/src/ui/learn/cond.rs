//! The conditions of Know your PC (docs/design/ui.md section 3.10): a small predicate language over the inventory
//! facts and the source states, three-valued so that a lesson whose facts are unknown stays hidden (fail closed).
//!
//! ```text
//! cond   := or
//! or     := and ("or" and)*
//! and    := unary ("and" unary)*
//! unary  := "not" unary | "(" cond ")" | atom
//! atom   := "always"
//!         | KEY ("=" | "!=" | "^=") STRING
//!         | KEY ("=" | "!=" | ">" | ">=" | "<" | "<=") NUMBER [UNIT]
//!         | "has(" PATTERN ")" | "any(" PATTERN op value ")" | "count(" PATTERN ")" op INTEGER
//!         | "source(" NAME ")" ("ok" | "unavailable")
//! ```
//!
//! A condition is written by the lesson authors and compiled in, but it is parsed with bounded sizes and evaluated
//! without indexing or unchecked arithmetic, and the facts it reads are external input (AGENTS.md section 15): a
//! malformed condition is an error, never a panic, and an absurd fact makes its atom unknown.

use perfy_model::status::SourceStatus;
use std::collections::BTreeMap;

/// Longest condition, bytes.
pub const MAX_TEXT: usize = 2048;
/// Most atoms in one condition.
pub const MAX_ATOMS: usize = 64;
/// Deepest nesting of `not` and parentheses.
pub const MAX_DEPTH: usize = 8;
/// Longest key or pattern, bytes.
pub const MAX_KEY: usize = 96;
/// Longest quoted string, bytes.
pub const MAX_STRING: usize = 120;
/// Most digits of a number (a longer one is not a number Perfy compares).
const MAX_DIGITS: usize = 24;

/// What the conditions and the slots read: the inventory facts and the state of each source as About shows it (one
/// per source name, each of the agent's GPU sources by its own state: `pages::learn::Inputs`). `None` while the
/// service has sent none: every atom but `always` is then unknown.
#[derive(Debug, Clone, Copy, Default)]
pub struct Machine<'a> {
    pub facts: Option<&'a BTreeMap<String, String>>,
    pub sources: Option<&'a BTreeMap<String, SourceStatus>>,
}

impl Machine<'static> {
    /// The machine of no facts and no sources: the general form of every lesson.
    pub const NONE: Machine<'static> = Machine {
        facts: None,
        sources: None,
    };
}

impl<'a> Machine<'a> {
    /// The value of `key`, trimmed; `None` when absent or blank.
    pub fn fact(&self, key: &str) -> Option<&'a str> {
        crate::ui::facts::fact(self.facts, key)
    }

    /// The (key, value) facts whose key `pattern` matches, with a non-blank value, in key order.
    pub fn matching(&self, pattern: &str) -> Vec<(&'a str, &'a str)> {
        let Some(facts) = self.facts else {
            return Vec::new();
        };
        // The keys before the first `*` share its prefix: only that range of the map is read.
        let prefix = pattern.split('*').next().unwrap_or("");
        facts
            .range::<str, _>((
                std::ops::Bound::Included(prefix),
                std::ops::Bound::Unbounded,
            ))
            .take_while(|(k, _)| k.starts_with(prefix))
            .filter(|(k, _)| matches(pattern, k))
            .map(|(k, v)| (k.as_str(), v.trim()))
            .filter(|(_, v)| !v.is_empty())
            .collect()
    }

    /// The instances of `pattern` (`gpu.*`): for each key prefix it matches (`gpu.3`), the facts under that prefix
    /// keyed relative to it (`device`, `kind`), in key order. At most [`MAX_INSTANCES`].
    pub fn instances(&self, pattern: &str) -> Vec<BTreeMap<String, String>> {
        let Some(facts) = self.facts else {
            return Vec::new();
        };
        let segments = pattern.split('.').count();
        let prefix = pattern.split('*').next().unwrap_or("");
        let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for (key, value) in facts
            .range::<str, _>((
                std::ops::Bound::Included(prefix),
                std::ops::Bound::Unbounded,
            ))
            .take_while(|(k, _)| k.starts_with(prefix))
        {
            let mut parts = key.splitn(segments.saturating_add(1), '.');
            let head: Vec<&str> = parts.by_ref().take(segments).collect();
            let (Some(rest), true) = (parts.next(), head.len() == segments) else {
                continue;
            };
            let instance = head.join(".");
            if !matches(pattern, &instance) || value.trim().is_empty() {
                continue;
            }
            if !out.contains_key(&instance) && out.len() >= MAX_INSTANCES {
                continue;
            }
            out.entry(instance)
                .or_default()
                .insert(rest.to_owned(), value.clone());
        }
        out.into_values().collect()
    }
}

/// Most instances one `where` reads.
pub const MAX_INSTANCES: usize = 64;

/// A truth value with "unknown".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Truth {
    True,
    False,
    Unknown,
}

impl Truth {
    pub fn of(b: bool) -> Truth {
        if b { Truth::True } else { Truth::False }
    }

    /// Not: unknown stays unknown.
    pub fn negate(self) -> Truth {
        match self {
            Truth::True => Truth::False,
            Truth::False => Truth::True,
            Truth::Unknown => Truth::Unknown,
        }
    }

    /// And: false if either is false, true if both are true, unknown otherwise.
    pub fn and(self, other: Truth) -> Truth {
        match (self, other) {
            (Truth::False, _) | (_, Truth::False) => Truth::False,
            (Truth::True, Truth::True) => Truth::True,
            _ => Truth::Unknown,
        }
    }

    /// Or: true if either is true, false if both are false, unknown otherwise.
    pub fn or(self, other: Truth) -> Truth {
        match (self, other) {
            (Truth::True, _) | (_, Truth::True) => Truth::True,
            (Truth::False, Truth::False) => Truth::False,
            _ => Truth::Unknown,
        }
    }
}

/// A comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    /// `^=`: the fact starts with the string.
    Prefix,
    Gt,
    Ge,
    Lt,
    Le,
}

impl Op {
    fn holds(self, ordering: std::cmp::Ordering) -> bool {
        use std::cmp::Ordering::*;
        match self {
            Op::Eq => ordering == Equal,
            Op::Ne => ordering != Equal,
            Op::Gt => ordering == Greater,
            Op::Ge => ordering != Less,
            Op::Lt => ordering == Less,
            Op::Le => ordering != Greater,
            Op::Prefix => false,
        }
    }
}

/// The value a fact is compared with.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    /// A number; `bytes` when written with a byte unit (KiB, MiB, GiB), the value then in bytes.
    Number {
        value: f64,
        bytes: bool,
    },
}

/// A parsed condition.
#[derive(Debug, Clone, PartialEq)]
pub enum Cond {
    Always,
    /// `KEY op value`.
    Compare {
        key: String,
        op: Op,
        value: Value,
    },
    /// `has(PATTERN)`.
    Has(String),
    /// `any(PATTERN op value)`.
    Any {
        pattern: String,
        op: Op,
        value: Value,
    },
    /// `count(PATTERN) op n`.
    Count {
        pattern: String,
        op: Op,
        n: u64,
    },
    /// `any(PATTERN where cond)`: some instance of `PATTERN` (`gpu.*`) whose own facts, keyed relative to it
    /// (`device`, `kind`), make `cond` true.
    AnyWhere {
        pattern: String,
        cond: Box<Cond>,
    },
    /// `count(PATTERN where cond) op n`: the number of instances whose own facts make `cond` true.
    CountWhere {
        pattern: String,
        cond: Box<Cond>,
        op: Op,
        n: u64,
    },
    /// `source(NAME) ok` (`ok` true) or `unavailable` (`ok` false).
    Source {
        name: String,
        ok: bool,
    },
    Not(Box<Cond>),
    And(Vec<Cond>),
    Or(Vec<Cond>),
}

/// Why a condition does not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CondError(pub String);

impl std::fmt::Display for CondError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn error<T>(text: impl Into<String>) -> Result<T, CondError> {
    Err(CondError(text.into()))
}

/// Whether `key` matches `pattern`: the same number of dot-separated segments, each equal, or with its one `*`
/// standing for one or more digits (`cpu.pkg*.ccd*.l3_bytes` matches `cpu.pkg0.ccd1.l3_bytes`).
pub fn matches(pattern: &str, key: &str) -> bool {
    let mut p = pattern.split('.');
    let mut k = key.split('.');
    loop {
        match (p.next(), k.next()) {
            (None, None) => return true,
            (Some(ps), Some(ks)) => {
                let ok = match ps.split_once('*') {
                    None => ps == ks,
                    Some((head, tail)) => ks
                        .strip_prefix(head)
                        .and_then(|rest| rest.strip_suffix(tail))
                        .is_some_and(|digits| {
                            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
                        }),
                };
                if !ok {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// Whether `text` is a valid key (`pattern` false) or pattern (`pattern` true): dot-separated segments of lower-case
/// letters, digits and `_`, a pattern's segments with at most one `*` each, starting with a letter, at most
/// [`MAX_KEY`] bytes.
pub fn valid_key(text: &str, pattern: bool) -> bool {
    text.len() <= MAX_KEY
        && text.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && text.split('.').all(|seg| {
            !seg.is_empty()
                && seg.bytes().filter(|b| *b == b'*').count() <= usize::from(pattern)
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'*')
        })
}

/// A number written in a fact: `6000`, `32 GiB`, `6000 MT/s`, `-3.5`; the unit, if any, after one space. A byte unit
/// gives bytes (`Some(true)`), another unit `Some(false)`, none `None`.
fn fact_number(text: &str) -> Option<(f64, Option<bool>)> {
    let (number, unit) = match text.split_once(' ') {
        Some((n, u)) => (n, Some(u)),
        None => (text, None),
    };
    let value = plain_number(number)?;
    match unit {
        None => Some((value, None)),
        Some(u) if u.contains(' ') || u.is_empty() => None,
        Some(u) => match byte_factor(u) {
            Some(factor) => Some((value * factor, Some(true))),
            None => Some((value, Some(false))),
        },
    }
}

/// `-12.5` and the like: an optional minus, digits, an optional fraction; at most [`MAX_DIGITS`] digits.
fn plain_number(text: &str) -> Option<f64> {
    let body = text.strip_prefix('-').unwrap_or(text);
    let (int, frac) = match body.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (body, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || frac.is_some_and(|f| !digits(f)) {
        return None;
    }
    if int.len().saturating_add(frac.map_or(0, str::len)) > MAX_DIGITS {
        return None;
    }
    text.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// The bytes of one `unit`: B, KiB, MiB, GiB, TiB.
fn byte_factor(unit: &str) -> Option<f64> {
    match unit {
        "B" => Some(1.0),
        "KiB" => Some(1024.0),
        "MiB" => Some(1_048_576.0),
        "GiB" => Some(1_073_741_824.0),
        "TiB" => Some(1_099_511_627_776.0),
        _ => None,
    }
}

/// `fact op value`: unknown when the fact is not a number of the value's kind (bytes against bytes, a plain number
/// against a number without a byte unit).
fn compare(fact: &str, op: Op, value: &Value) -> Truth {
    match value {
        Value::Text(text) => match op {
            Op::Eq => Truth::of(fact == text),
            Op::Ne => Truth::of(fact != text),
            Op::Prefix => Truth::of(fact.starts_with(text.as_str())),
            _ => Truth::Unknown,
        },
        Value::Number { value, bytes } => {
            if op == Op::Prefix {
                return Truth::Unknown;
            }
            let Some((got, unit)) = fact_number(fact) else {
                return Truth::Unknown;
            };
            let kinds_agree = match unit {
                None => true,
                Some(is_bytes) => is_bytes == *bytes,
            };
            if !kinds_agree {
                return Truth::Unknown;
            }
            match got.partial_cmp(value) {
                Some(ordering) => Truth::of(op.holds(ordering)),
                None => Truth::Unknown,
            }
        }
    }
}

impl Cond {
    /// Parses `text` (see the module documentation).
    pub fn parse(text: &str) -> Result<Cond, CondError> {
        if text.len() > MAX_TEXT {
            return error(format!("longer than {MAX_TEXT} bytes"));
        }
        let tokens = tokens(text)?;
        let mut parser = Parser {
            tokens: &tokens,
            at: 0,
            atoms: 0,
        };
        let cond = parser.or(0)?;
        match parser.peek() {
            None => Ok(cond),
            Some(t) => error(format!("unexpected {}", t.describe())),
        }
    }

    /// Whether the condition is `always`.
    pub fn is_always(&self) -> bool {
        matches!(self, Cond::Always)
    }

    /// The condition's value on `machine`.
    pub fn eval(&self, machine: &Machine<'_>) -> Truth {
        match self {
            Cond::Always => Truth::True,
            Cond::Compare { key, op, value } => {
                if machine.facts.is_none() {
                    return Truth::Unknown;
                }
                match machine.fact(key) {
                    Some(fact) => compare(fact, *op, value),
                    None => Truth::Unknown,
                }
            }
            Cond::Has(pattern) => match machine.facts {
                None => Truth::Unknown,
                Some(_) => Truth::of(!machine.matching(pattern).is_empty()),
            },
            Cond::Any { pattern, op, value } => {
                if machine.facts.is_none() {
                    return Truth::Unknown;
                }
                let found = machine.matching(pattern);
                if found.is_empty() {
                    return Truth::Unknown;
                }
                found
                    .iter()
                    .map(|(_, v)| compare(v, *op, value))
                    .fold(Truth::False, Truth::or)
            }
            Cond::Count { pattern, op, n } => match machine.facts {
                None => Truth::Unknown,
                Some(_) => {
                    let count = machine.matching(pattern).len() as u64;
                    Truth::of(op.holds(count.cmp(n)))
                }
            },
            Cond::AnyWhere { pattern, cond } => {
                if machine.facts.is_none() {
                    return Truth::Unknown;
                }
                let instances = machine.instances(pattern);
                if instances.is_empty() {
                    return Truth::Unknown;
                }
                instances
                    .iter()
                    .map(|facts| {
                        cond.eval(&Machine {
                            facts: Some(facts),
                            sources: machine.sources,
                        })
                    })
                    .fold(Truth::False, Truth::or)
            }
            Cond::CountWhere {
                pattern,
                cond,
                op,
                n,
            } => {
                if machine.facts.is_none() {
                    return Truth::Unknown;
                }
                let count = machine
                    .instances(pattern)
                    .iter()
                    .filter(|facts| {
                        cond.eval(&Machine {
                            facts: Some(facts),
                            sources: machine.sources,
                        }) == Truth::True
                    })
                    .count() as u64;
                Truth::of(op.holds(count.cmp(n)))
            }
            Cond::Source { name, ok } => {
                let Some(sources) = machine.sources else {
                    return Truth::Unknown;
                };
                match sources.get(name) {
                    None => Truth::Unknown,
                    Some(status) => {
                        let delivers =
                            matches!(status, SourceStatus::Ok | SourceStatus::Degraded { .. });
                        Truth::of(delivers == *ok)
                    }
                }
            }
            Cond::Not(inner) => inner.eval(machine).negate(),
            Cond::And(parts) => parts
                .iter()
                .map(|p| p.eval(machine))
                .fold(Truth::True, Truth::and),
            Cond::Or(parts) => parts
                .iter()
                .map(|p| p.eval(machine))
                .fold(Truth::False, Truth::or),
        }
    }

    /// The (key or pattern, string) of each `=` and `^=` atom with a string that is not under a `not`: the facts
    /// that must hold for the condition to hold when its parts are joined by `and` (the vendor checks of the tests).
    pub fn required_texts(&self) -> Vec<(String, Op, String)> {
        let mut out = Vec::new();
        self.collect_texts(false, &mut out);
        out
    }

    fn collect_texts(&self, negated: bool, out: &mut Vec<(String, Op, String)>) {
        match self {
            Cond::Compare {
                key,
                op,
                value: Value::Text(t),
            }
            | Cond::Any {
                pattern: key,
                op,
                value: Value::Text(t),
            } if !negated && matches!(op, Op::Eq | Op::Prefix) => {
                out.push((key.clone(), *op, t.clone()));
            }
            Cond::AnyWhere { pattern, cond } if !negated => {
                let mut inner = Vec::new();
                cond.collect_texts(false, &mut inner);
                out.extend(
                    inner
                        .into_iter()
                        .map(|(k, op, v)| (format!("{pattern}.{k}"), op, v)),
                );
            }
            Cond::Not(inner) => inner.collect_texts(!negated, out),
            Cond::And(parts) | Cond::Or(parts) => {
                for p in parts {
                    p.collect_texts(negated, out);
                }
            }
            _ => {}
        }
    }
}

/// A token of a condition.
#[derive(Debug, Clone, PartialEq)]
enum Token {
    /// A key, pattern, keyword, unit or source name.
    Word(String),
    Number(f64),
    Text(String),
    Open,
    Close,
    Op(Op),
}

impl Token {
    fn describe(&self) -> String {
        match self {
            Token::Word(w) => format!("\"{w}\""),
            Token::Number(_) => "a number".to_owned(),
            Token::Text(_) => "a string".to_owned(),
            Token::Open => "\"(\"".to_owned(),
            Token::Close => "\")\"".to_owned(),
            Token::Op(_) => "an operator".to_owned(),
        }
    }
}

fn tokens(text: &str) -> Result<Vec<Token>, CondError> {
    if !text.is_ascii() {
        return error("not ASCII");
    }
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        let rest = text.get(i..).unwrap_or("");
        let two = rest.get(..2).unwrap_or("");
        let (token, len) = match b {
            b' ' | b'\t' => {
                i += 1;
                continue;
            }
            b'(' => (Token::Open, 1),
            b')' => (Token::Close, 1),
            _ if two == "!=" => (Token::Op(Op::Ne), 2),
            _ if two == "^=" => (Token::Op(Op::Prefix), 2),
            _ if two == ">=" => (Token::Op(Op::Ge), 2),
            _ if two == "<=" => (Token::Op(Op::Le), 2),
            b'=' => (Token::Op(Op::Eq), 1),
            b'>' => (Token::Op(Op::Gt), 1),
            b'<' => (Token::Op(Op::Lt), 1),
            b'"' => {
                let body = rest.get(1..).unwrap_or("");
                let Some(end) = body.find('"') else {
                    return error("a string without its closing quote");
                };
                let s = body.get(..end).unwrap_or("");
                if s.len() > MAX_STRING || s.bytes().any(|c| c.is_ascii_control()) {
                    return error("a string too long or with a control character");
                }
                (Token::Text(s.to_owned()), end.saturating_add(2))
            }
            b'-' | b'0'..=b'9' => {
                let len = rest
                    .bytes()
                    .enumerate()
                    .take_while(|(k, c)| {
                        c.is_ascii_digit() || *c == b'.' || (*k == 0 && *c == b'-')
                    })
                    .count();
                let word = rest.get(..len).unwrap_or("");
                match plain_number(word) {
                    Some(v) => (Token::Number(v), len),
                    None => return error(format!("\"{word}\" is not a number")),
                }
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let len = rest
                    .bytes()
                    .take_while(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'*' | b'-')
                    })
                    .count();
                (Token::Word(rest.get(..len).unwrap_or("").to_owned()), len)
            }
            _ => return error(format!("unexpected character \"{}\"", char::from(b))),
        };
        out.push(token);
        i = i.saturating_add(len.max(1));
    }
    Ok(out)
}

struct Parser<'t> {
    tokens: &'t [Token],
    at: usize,
    atoms: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn next(&mut self) -> Option<&Token> {
        let t = self.tokens.get(self.at);
        self.at = self.at.saturating_add(1);
        t
    }

    fn keyword(&self, word: &str) -> bool {
        matches!(self.peek(), Some(Token::Word(w)) if w == word)
    }

    fn expect(&mut self, want: &Token, what: &str) -> Result<(), CondError> {
        match self.next() {
            Some(t) if t == want => Ok(()),
            Some(t) => error(format!("{what} expected, found {}", t.describe())),
            None => error(format!("{what} expected at the end")),
        }
    }

    fn or(&mut self, depth: usize) -> Result<Cond, CondError> {
        let mut parts = vec![self.and(depth)?];
        while self.keyword("or") {
            self.at = self.at.saturating_add(1);
            parts.push(self.and(depth)?);
        }
        Ok(if parts.len() == 1 {
            parts.pop().unwrap_or(Cond::Always)
        } else {
            Cond::Or(parts)
        })
    }

    fn and(&mut self, depth: usize) -> Result<Cond, CondError> {
        let mut parts = vec![self.unary(depth)?];
        while self.keyword("and") {
            self.at = self.at.saturating_add(1);
            parts.push(self.unary(depth)?);
        }
        Ok(if parts.len() == 1 {
            parts.pop().unwrap_or(Cond::Always)
        } else {
            Cond::And(parts)
        })
    }

    fn unary(&mut self, depth: usize) -> Result<Cond, CondError> {
        if depth >= MAX_DEPTH {
            return error(format!("nested deeper than {MAX_DEPTH}"));
        }
        if self.keyword("not") {
            self.at = self.at.saturating_add(1);
            return Ok(Cond::Not(Box::new(self.unary(depth.saturating_add(1))?)));
        }
        if self.peek() == Some(&Token::Open) {
            self.at = self.at.saturating_add(1);
            let inner = self.or(depth.saturating_add(1))?;
            self.expect(&Token::Close, "\")\"")?;
            return Ok(inner);
        }
        self.atom(depth)
    }

    fn atom(&mut self, depth: usize) -> Result<Cond, CondError> {
        self.atoms = self.atoms.saturating_add(1);
        if self.atoms > MAX_ATOMS {
            return error(format!("more than {MAX_ATOMS} atoms"));
        }
        let word = match self.next() {
            Some(Token::Word(w)) => w.clone(),
            Some(t) => return error(format!("a fact expected, found {}", t.describe())),
            None => return error("a fact expected at the end"),
        };
        let call = self.peek() == Some(&Token::Open);
        match word.as_str() {
            "always" => Ok(Cond::Always),
            "has" | "any" | "count" | "source" if call => {
                self.at = self.at.saturating_add(1);
                self.call(&word, depth)
            }
            "and" | "or" | "not" | "ok" | "unavailable" | "where" => {
                error(format!("\"{word}\" where a fact was expected"))
            }
            _ => {
                if !valid_key(&word, false) {
                    return error(format!("\"{word}\" is not a fact key"));
                }
                let (op, value) = self.comparison()?;
                Ok(Cond::Compare {
                    key: word,
                    op,
                    value,
                })
            }
        }
    }

    /// The rest of `has(`, `any(`, `count(` or `source(`.
    fn call(&mut self, name: &str, depth: usize) -> Result<Cond, CondError> {
        let arg = match self.next() {
            Some(Token::Word(w)) => w.clone(),
            _ => return error(format!("{name}() needs a key")),
        };
        if name == "source" {
            let valid = arg.len() <= 32
                && arg
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !valid {
                return error(format!("\"{arg}\" is not a source name"));
            }
            self.expect(&Token::Close, "\")\"")?;
            let ok = match self.next() {
                Some(Token::Word(w)) if w == "ok" => true,
                Some(Token::Word(w)) if w == "unavailable" => false,
                _ => return error("source() is followed by ok or unavailable"),
            };
            return Ok(Cond::Source { name: arg, ok });
        }
        if !valid_key(&arg, true) {
            return error(format!("\"{arg}\" is not a fact key or pattern"));
        }
        match name {
            "has" => {
                self.expect(&Token::Close, "\")\"")?;
                Ok(Cond::Has(arg))
            }
            "any" | "count" if self.keyword("where") => {
                if !arg.ends_with('*') {
                    return error(format!(
                        "\"{arg}\" where: the pattern ends with an index, as gpu.*"
                    ));
                }
                self.at = self.at.saturating_add(1);
                let cond = Box::new(self.or(depth.saturating_add(1))?);
                self.expect(&Token::Close, "\")\"")?;
                if name == "any" {
                    return Ok(Cond::AnyWhere { pattern: arg, cond });
                }
                let (op, n) = self.count_comparison()?;
                Ok(Cond::CountWhere {
                    pattern: arg,
                    cond,
                    op,
                    n,
                })
            }
            "any" => {
                let (op, value) = self.comparison()?;
                self.expect(&Token::Close, "\")\"")?;
                Ok(Cond::Any {
                    pattern: arg,
                    op,
                    value,
                })
            }
            _ => {
                self.expect(&Token::Close, "\")\"")?;
                let (op, n) = self.count_comparison()?;
                Ok(Cond::Count {
                    pattern: arg,
                    op,
                    n,
                })
            }
        }
    }

    /// The `op n` after `count(...)`.
    fn count_comparison(&mut self) -> Result<(Op, u64), CondError> {
        let op = match self.next() {
            Some(Token::Op(op)) if *op != Op::Prefix => *op,
            _ => return error("count() is followed by a comparison"),
        };
        let n = match self.next() {
            Some(Token::Number(v)) if v.fract() == 0.0 && *v >= 0.0 && *v < 1e15 => *v as u64,
            _ => return error("count() is compared with a whole number"),
        };
        Ok((op, n))
    }

    /// `op value [unit]`.
    fn comparison(&mut self) -> Result<(Op, Value), CondError> {
        let op = match self.next() {
            Some(Token::Op(op)) => *op,
            Some(t) => return error(format!("a comparison expected, found {}", t.describe())),
            None => return error("a comparison expected at the end"),
        };
        match self.next().cloned() {
            Some(Token::Text(t)) => {
                if matches!(op, Op::Eq | Op::Ne | Op::Prefix) {
                    Ok((op, Value::Text(t)))
                } else {
                    error("a string is compared with =, != or ^= only")
                }
            }
            Some(Token::Number(v)) => {
                if op == Op::Prefix {
                    return error("^= takes a string");
                }
                let factor = match self.peek() {
                    Some(Token::Word(u)) => byte_factor(u).filter(|_| u != "B"),
                    _ => None,
                };
                if factor.is_some() {
                    self.at = self.at.saturating_add(1);
                }
                Ok((
                    op,
                    Value::Number {
                        value: v * factor.unwrap_or(1.0),
                        bytes: factor.is_some(),
                    },
                ))
            }
            _ => error("a value expected after the comparison"),
        }
    }
}

#[cfg(test)]
#[path = "cond_tests.rs"]
mod tests;
