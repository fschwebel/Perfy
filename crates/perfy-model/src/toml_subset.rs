//! Strict TOML subset used by `config.toml` (DEC-67, architecture.md §4).
//!
//! Accepted: tables (`[name]`, bare name), `key = value` with bare keys, basic strings with the escapes `\b \t \n \f
//! \r \" \\`, decimal integers (`i64`), decimal floats, booleans and single- or multi-line arrays of one scalar type,
//! comments, LF or CRLF line ends and one leading UTF-8 byte order mark. Every accepted document means the same thing
//! under TOML 1.0 and 1.1.
//!
//! Rejected with a line and column (1-based, columns counted in characters): dotted and quoted keys, arrays of tables,
//! inline tables, nested and mixed-type arrays, literal and multi-line strings, `\u`, `\U` and every other escape,
//! dates and times, `inf` and `nan`, hexadecimal, octal and binary integers, underscores in numbers, control
//! characters other than tab, duplicate keys and tables, and a table whose name is already a root key.
//!
//! Bounds: input ≤ [`MAX_INPUT_BYTES`], keys ≤ [`MAX_KEY_BYTES`], strings ≤ [`MAX_STRING_BYTES`] after unescaping,
//! arrays ≤ [`MAX_ARRAY_LEN`] elements, ≤ [`MAX_TABLES`] tables and ≤ [`MAX_KEYS_PER_TABLE`] keys per table. Values
//! nest at most one level (arrays of scalars) by construction. The parser has no recursion and never panics.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use std::fmt;
use std::mem::discriminant;

/// Largest accepted input, byte order mark included.
pub const MAX_INPUT_BYTES: usize = 64 * 1024;
/// Longest key or table name, in bytes.
pub const MAX_KEY_BYTES: usize = 64;
/// Longest string value, in bytes after unescaping.
pub const MAX_STRING_BYTES: usize = 4096;
/// Most elements in one array.
pub const MAX_ARRAY_LEN: usize = 1024;
/// Most `[table]` headers in one document.
pub const MAX_TABLES: usize = 64;
/// Most keys in one table (the root table included).
pub const MAX_KEYS_PER_TABLE: usize = 256;

/// Position in the source: 1-based line and column (columns count characters). `Pos::default()` (0, 0) marks a
/// value that was built in code rather than parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pos {
    pub line: u32,
    pub column: u32,
}

impl fmt::Display for Pos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}, column {}", self.line, self.column)
    }
}

/// A single value.
#[derive(Debug, Clone, PartialEq)]
pub enum Scalar {
    String(String),
    Integer(i64),
    Float(f64),
    Boolean(bool),
}

impl Scalar {
    /// TOML type name, for error messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            Scalar::String(_) => "string",
            Scalar::Integer(_) => "integer",
            Scalar::Float(_) => "float",
            Scalar::Boolean(_) => "boolean",
        }
    }
}

/// A value: a scalar or an array of scalars of one type.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Scalar(Scalar),
    Array(Vec<Scalar>),
}

impl Value {
    /// TOML type name, for error messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Scalar(s) => s.type_name(),
            Value::Array(_) => "array",
        }
    }
}

/// One `key = value` line.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub key: String,
    pub value: Value,
    /// Position of the key.
    pub pos: Pos,
}

/// A `[name]` table and its entries, in source order.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub name: String,
    /// Position of the `[`.
    pub pos: Pos,
    pub entries: Vec<Entry>,
}

/// A parsed document: root entries, then tables, both in source order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Document {
    pub root: Vec<Entry>,
    pub tables: Vec<Table>,
}

impl Document {
    /// The table named `name`, if present.
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.iter().find(|t| t.name == name)
    }
}

/// Construct outside the subset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Construct {
    DottedKey,
    QuotedKey,
    ArrayOfTables,
    InlineTable,
    NestedArray,
    LiteralString,
    MultiLineString,
    UnicodeEscape,
    DateTime,
    SpecialFloat,
    RadixInteger,
    Underscore,
}

impl Construct {
    fn describe(self) -> &'static str {
        match self {
            Construct::DottedKey => "dotted keys",
            Construct::QuotedKey => "quoted keys",
            Construct::ArrayOfTables => "arrays of tables",
            Construct::InlineTable => "inline tables",
            Construct::NestedArray => "nested arrays",
            Construct::LiteralString => "literal strings",
            Construct::MultiLineString => "multi-line strings",
            Construct::UnicodeEscape => "\\u and \\U escapes",
            Construct::DateTime => "dates and times",
            Construct::SpecialFloat => "inf and nan",
            Construct::RadixInteger => "hexadecimal, octal and binary integers",
            Construct::Underscore => "underscores in numbers",
        }
    }
}

/// Size limit that was exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    KeyLength,
    StringLength,
    ArrayLength,
    Tables,
    KeysPerTable,
}

impl Limit {
    fn describe(self) -> (&'static str, usize) {
        match self {
            Limit::KeyLength => ("key length in bytes", MAX_KEY_BYTES),
            Limit::StringLength => ("string length in bytes", MAX_STRING_BYTES),
            Limit::ArrayLength => ("array length", MAX_ARRAY_LEN),
            Limit::Tables => ("number of tables", MAX_TABLES),
            Limit::KeysPerTable => ("number of keys in a table", MAX_KEYS_PER_TABLE),
        }
    }
}

/// Why a document was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseErrorKind {
    InputTooLarge,
    InvalidUtf8,
    /// A control character other than tab, LF or the CR of a CRLF pair (code point).
    ControlCharacter(u32),
    ExpectedKey,
    ExpectedEquals,
    ExpectedValue,
    ExpectedEndOfLine,
    ExpectedCommaOrBracket,
    ExpectedClosingBracket,
    UnterminatedString,
    UnterminatedArray,
    /// A backslash followed by this character (`None`: a line end).
    InvalidEscape(Option<char>),
    InvalidNumber(&'static str),
    /// A bare word that is not `true` or `false`.
    InvalidLiteral,
    IntegerOutOfRange,
    FloatOutOfRange,
    MixedArray,
    Unsupported(Construct),
    DuplicateKey(String),
    DuplicateTable(String),
    TableNameIsKey(String),
    LimitExceeded(Limit),
}

/// A rejected document: what and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub pos: Pos,
    pub kind: ParseErrorKind,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.pos)?;
        match &self.kind {
            ParseErrorKind::InputTooLarge => {
                write!(f, "input is larger than {MAX_INPUT_BYTES} bytes")
            }
            ParseErrorKind::InvalidUtf8 => f.write_str("invalid UTF-8"),
            ParseErrorKind::ControlCharacter(c) => {
                write!(f, "control character U+{c:04X} is not allowed")
            }
            ParseErrorKind::ExpectedKey => {
                f.write_str("expected a bare key (letters, digits, '_' or '-')")
            }
            ParseErrorKind::ExpectedEquals => f.write_str("expected '=' after the key"),
            ParseErrorKind::ExpectedValue => f.write_str("expected a value"),
            ParseErrorKind::ExpectedEndOfLine => {
                f.write_str("expected a comment or the end of the line")
            }
            ParseErrorKind::ExpectedCommaOrBracket => {
                f.write_str("expected ',' or ']' in the array")
            }
            ParseErrorKind::ExpectedClosingBracket => {
                f.write_str("expected ']' to close the table header")
            }
            ParseErrorKind::UnterminatedString => f.write_str("string is not closed on this line"),
            ParseErrorKind::UnterminatedArray => f.write_str("array is not closed"),
            ParseErrorKind::InvalidEscape(Some(c)) => {
                write!(
                    f,
                    "invalid escape sequence (backslash before U+{:04X})",
                    u32::from(*c)
                )
            }
            ParseErrorKind::InvalidEscape(None) => {
                f.write_str("invalid escape sequence (backslash at end of line)")
            }
            ParseErrorKind::InvalidNumber(why) => write!(f, "invalid number: {why}"),
            ParseErrorKind::InvalidLiteral => f.write_str(
                "invalid value (strings need double quotes; booleans are true or false)",
            ),
            ParseErrorKind::IntegerOutOfRange => f.write_str("integer does not fit in 64 bits"),
            ParseErrorKind::FloatOutOfRange => f.write_str("float is out of range"),
            ParseErrorKind::MixedArray => f.write_str("array elements must all have the same type"),
            ParseErrorKind::Unsupported(c) => write!(f, "{} are not supported", c.describe()),
            ParseErrorKind::DuplicateKey(k) => write!(f, "key `{k}` is defined twice"),
            ParseErrorKind::DuplicateTable(t) => write!(f, "table [{t}] is defined twice"),
            ParseErrorKind::TableNameIsKey(t) => {
                write!(f, "table [{t}] has the name of a root key")
            }
            ParseErrorKind::LimitExceeded(l) => {
                let (what, max) = l.describe();
                write!(f, "{what} exceeds the limit of {max}")
            }
        }
    }
}

impl std::error::Error for ParseError {}

type PResult<T> = Result<T, ParseError>;

fn error<T>(pos: Pos, kind: ParseErrorKind) -> PResult<T> {
    Err(ParseError { pos, kind })
}

/// Parses raw file content: checks the size first, then UTF-8, then the grammar.
pub fn parse_bytes(input: &[u8]) -> PResult<Document> {
    if input.len() > MAX_INPUT_BYTES {
        return error(Pos { line: 1, column: 1 }, ParseErrorKind::InputTooLarge);
    }
    match std::str::from_utf8(input) {
        Ok(text) => parse(text),
        Err(e) => {
            let valid = input.get(..e.valid_up_to()).unwrap_or_default();
            let prefix = std::str::from_utf8(valid).unwrap_or_default();
            error(end_position(prefix), ParseErrorKind::InvalidUtf8)
        }
    }
}

/// Parses a document.
pub fn parse(input: &str) -> PResult<Document> {
    if input.len() > MAX_INPUT_BYTES {
        return error(Pos { line: 1, column: 1 }, ParseErrorKind::InputTooLarge);
    }
    let text = input.strip_prefix('\u{feff}').unwrap_or(input);
    check_characters(text)?;
    let mut parser = Parser {
        cur: Cursor {
            rest: text,
            line: 1,
            column: 1,
        },
        doc: Document::default(),
    };
    parser.document()?;
    Ok(parser.doc)
}

/// Position just after `text`.
fn end_position(text: &str) -> Pos {
    let mut cur = Cursor {
        rest: text,
        line: 1,
        column: 1,
    };
    while cur.bump().is_some() {}
    cur.pos()
}

/// Rejects control characters other than tab, LF and the CR of a CRLF pair, wherever they appear.
fn check_characters(text: &str) -> PResult<()> {
    let mut cur = Cursor {
        rest: text,
        line: 1,
        column: 1,
    };
    loop {
        let pos = cur.pos();
        let Some(c) = cur.bump() else { return Ok(()) };
        let allowed = match c {
            '\t' | '\n' => true,
            '\r' => cur.peek() == Some('\n'),
            '\u{0}'..='\u{1f}' | '\u{7f}' => false,
            _ => true,
        };
        if !allowed {
            return error(pos, ParseErrorKind::ControlCharacter(u32::from(c)));
        }
    }
}

fn is_bare_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Whether `key` is a valid bare key within the length limit.
pub fn is_bare_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= MAX_KEY_BYTES && key.chars().all(is_bare_key_char)
}

struct Cursor<'a> {
    rest: &'a str,
    line: u32,
    column: u32,
}

impl<'a> Cursor<'a> {
    fn pos(&self) -> Pos {
        Pos {
            line: self.line,
            column: self.column,
        }
    }

    fn peek(&self) -> Option<char> {
        self.rest.chars().next()
    }

    fn starts_with(&self, prefix: &str) -> bool {
        self.rest.starts_with(prefix)
    }

    fn bump(&mut self) -> Option<char> {
        let mut chars = self.rest.chars();
        let c = chars.next()?;
        self.rest = chars.as_str();
        match c {
            '\n' => {
                self.line = self.line.saturating_add(1);
                self.column = 1;
            }
            '\r' => {}
            _ => self.column = self.column.saturating_add(1),
        }
        Some(c)
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.bump();
        }
    }

    fn skip_comment(&mut self) {
        if self.peek() == Some('#') {
            while !matches!(self.peek(), None | Some('\n' | '\r')) {
                self.bump();
            }
        }
    }

    /// Consumes LF or CRLF; returns whether one was there.
    fn eat_newline(&mut self) -> bool {
        if self.starts_with("\r\n") {
            self.bump();
            self.bump();
            true
        } else if self.starts_with("\n") {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Skips whitespace, comments and line ends (inside arrays).
    fn skip_blank(&mut self) {
        loop {
            self.skip_whitespace();
            self.skip_comment();
            if !self.eat_newline() {
                return;
            }
        }
    }

    /// Takes the longest prefix whose characters satisfy `accept`.
    fn take_while(&mut self, accept: impl Fn(char) -> bool) -> &'a str {
        let start = self.rest;
        let mut taken = 0usize;
        while let Some(c) = self.peek() {
            if !accept(c) {
                break;
            }
            self.bump();
            taken = taken.saturating_add(c.len_utf8());
        }
        start.get(..taken).unwrap_or_default()
    }
}

struct Parser<'a> {
    cur: Cursor<'a>,
    doc: Document,
}

impl Parser<'_> {
    fn document(&mut self) -> PResult<()> {
        loop {
            self.cur.skip_whitespace();
            match self.cur.peek() {
                None => return Ok(()),
                Some('\n' | '\r') => {
                    self.cur.eat_newline();
                }
                Some('#') => self.end_of_line()?,
                Some('[') => {
                    self.table_header()?;
                    self.end_of_line()?;
                }
                Some(_) => {
                    self.key_value()?;
                    self.end_of_line()?;
                }
            }
        }
    }

    /// After a header or key-value pair: optional whitespace and comment, then a line end or the end of input.
    fn end_of_line(&mut self) -> PResult<()> {
        self.cur.skip_whitespace();
        self.cur.skip_comment();
        if self.cur.peek().is_none() || self.cur.eat_newline() {
            Ok(())
        } else {
            error(self.cur.pos(), ParseErrorKind::ExpectedEndOfLine)
        }
    }

    fn key(&mut self) -> PResult<(String, Pos)> {
        let pos = self.cur.pos();
        let key = self.cur.take_while(is_bare_key_char);
        if key.is_empty() {
            return match self.cur.peek() {
                Some('"' | '\'') => error(pos, ParseErrorKind::Unsupported(Construct::QuotedKey)),
                _ => error(pos, ParseErrorKind::ExpectedKey),
            };
        }
        if key.len() > MAX_KEY_BYTES {
            return error(pos, ParseErrorKind::LimitExceeded(Limit::KeyLength));
        }
        let key = key.to_owned();
        self.cur.skip_whitespace();
        if self.cur.peek() == Some('.') {
            return error(
                self.cur.pos(),
                ParseErrorKind::Unsupported(Construct::DottedKey),
            );
        }
        Ok((key, pos))
    }

    fn table_header(&mut self) -> PResult<()> {
        let pos = self.cur.pos();
        self.cur.bump();
        if self.cur.peek() == Some('[') {
            return error(pos, ParseErrorKind::Unsupported(Construct::ArrayOfTables));
        }
        self.cur.skip_whitespace();
        let (name, _) = self.key()?;
        if self.cur.peek() != Some(']') {
            return error(self.cur.pos(), ParseErrorKind::ExpectedClosingBracket);
        }
        self.cur.bump();
        if self.doc.tables.iter().any(|t| t.name == name) {
            return error(pos, ParseErrorKind::DuplicateTable(name));
        }
        if self.doc.root.iter().any(|e| e.key == name) {
            return error(pos, ParseErrorKind::TableNameIsKey(name));
        }
        if self.doc.tables.len() >= MAX_TABLES {
            return error(pos, ParseErrorKind::LimitExceeded(Limit::Tables));
        }
        self.doc.tables.push(Table {
            name,
            pos,
            entries: Vec::new(),
        });
        Ok(())
    }

    fn key_value(&mut self) -> PResult<()> {
        let (key, pos) = self.key()?;
        if self.cur.peek() != Some('=') {
            return error(self.cur.pos(), ParseErrorKind::ExpectedEquals);
        }
        self.cur.bump();
        self.cur.skip_whitespace();
        let value = if self.cur.peek() == Some('[') {
            Value::Array(self.array()?)
        } else {
            Value::Scalar(self.scalar()?)
        };
        let entries = match self.doc.tables.last_mut() {
            Some(table) => &mut table.entries,
            None => &mut self.doc.root,
        };
        if entries.iter().any(|e| e.key == key) {
            return error(pos, ParseErrorKind::DuplicateKey(key));
        }
        if entries.len() >= MAX_KEYS_PER_TABLE {
            return error(pos, ParseErrorKind::LimitExceeded(Limit::KeysPerTable));
        }
        entries.push(Entry { key, value, pos });
        Ok(())
    }

    fn array(&mut self) -> PResult<Vec<Scalar>> {
        let open = self.cur.pos();
        self.cur.bump();
        let mut items: Vec<Scalar> = Vec::new();
        loop {
            self.cur.skip_blank();
            match self.cur.peek() {
                None => return error(open, ParseErrorKind::UnterminatedArray),
                Some(']') => {
                    self.cur.bump();
                    return Ok(items);
                }
                Some(_) => {}
            }
            let pos = self.cur.pos();
            let item = self.scalar()?;
            if let Some(first) = items.first()
                && discriminant(first) != discriminant(&item)
            {
                return error(pos, ParseErrorKind::MixedArray);
            }
            if items.len() >= MAX_ARRAY_LEN {
                return error(pos, ParseErrorKind::LimitExceeded(Limit::ArrayLength));
            }
            items.push(item);
            self.cur.skip_blank();
            match self.cur.peek() {
                Some(',') => {
                    self.cur.bump();
                }
                Some(']') => {
                    self.cur.bump();
                    return Ok(items);
                }
                None => return error(open, ParseErrorKind::UnterminatedArray),
                Some(_) => return error(self.cur.pos(), ParseErrorKind::ExpectedCommaOrBracket),
            }
        }
    }

    fn scalar(&mut self) -> PResult<Scalar> {
        let pos = self.cur.pos();
        match self.cur.peek() {
            Some('"') if self.cur.starts_with("\"\"\"") => {
                error(pos, ParseErrorKind::Unsupported(Construct::MultiLineString))
            }
            Some('"') => self.basic_string(),
            Some('\'') if self.cur.starts_with("'''") => {
                error(pos, ParseErrorKind::Unsupported(Construct::MultiLineString))
            }
            Some('\'') => error(pos, ParseErrorKind::Unsupported(Construct::LiteralString)),
            Some('{') => error(pos, ParseErrorKind::Unsupported(Construct::InlineTable)),
            Some('[') => error(pos, ParseErrorKind::Unsupported(Construct::NestedArray)),
            Some(c) if c.is_ascii_digit() || c == '+' || c == '-' => self.number(),
            Some(c) if c.is_ascii_alphabetic() => self.word(),
            _ => error(pos, ParseErrorKind::ExpectedValue),
        }
    }

    fn word(&mut self) -> PResult<Scalar> {
        let pos = self.cur.pos();
        let word = self.cur.take_while(is_bare_key_char);
        match word {
            "true" => Ok(Scalar::Boolean(true)),
            "false" => Ok(Scalar::Boolean(false)),
            "inf" | "nan" => error(pos, ParseErrorKind::Unsupported(Construct::SpecialFloat)),
            _ => error(pos, ParseErrorKind::InvalidLiteral),
        }
    }

    fn basic_string(&mut self) -> PResult<Scalar> {
        let open = self.cur.pos();
        self.cur.bump();
        let mut out = String::new();
        loop {
            let pos = self.cur.pos();
            let c = match self.cur.peek() {
                None | Some('\n' | '\r') => return error(open, ParseErrorKind::UnterminatedString),
                Some('"') => {
                    self.cur.bump();
                    return Ok(Scalar::String(out));
                }
                Some('\\') => {
                    self.cur.bump();
                    match self.cur.peek() {
                        Some('b') => '\u{8}',
                        Some('t') => '\t',
                        Some('n') => '\n',
                        Some('f') => '\u{c}',
                        Some('r') => '\r',
                        Some('"') => '"',
                        Some('\\') => '\\',
                        Some('u' | 'U') => {
                            return error(
                                pos,
                                ParseErrorKind::Unsupported(Construct::UnicodeEscape),
                            );
                        }
                        Some('\n' | '\r') | None => {
                            return error(pos, ParseErrorKind::InvalidEscape(None));
                        }
                        Some(other) => {
                            return error(pos, ParseErrorKind::InvalidEscape(Some(other)));
                        }
                    }
                }
                Some(c) => c,
            };
            self.cur.bump();
            if out.len().saturating_add(c.len_utf8()) > MAX_STRING_BYTES {
                return error(open, ParseErrorKind::LimitExceeded(Limit::StringLength));
            }
            out.push(c);
        }
    }

    fn number(&mut self) -> PResult<Scalar> {
        let pos = self.cur.pos();
        let token = self
            .cur
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-' | '.' | ':'));
        classify_number(token).map_err(|kind| ParseError { pos, kind })
    }
}

/// Validates a number token against the subset grammar, then converts it.
fn classify_number(token: &str) -> Result<Scalar, ParseErrorKind> {
    let body = token.strip_prefix(['+', '-']).unwrap_or(token);
    if body.starts_with("inf") || body.starts_with("nan") {
        return Err(ParseErrorKind::Unsupported(Construct::SpecialFloat));
    }
    if looks_like_date_time(token) {
        return Err(ParseErrorKind::Unsupported(Construct::DateTime));
    }
    if ["0x", "0o", "0b"].iter().any(|p| body.starts_with(p)) {
        return Err(ParseErrorKind::Unsupported(Construct::RadixInteger));
    }
    if body.contains('_') {
        return Err(ParseErrorKind::Unsupported(Construct::Underscore));
    }
    let mut chars = body.chars().peekable();
    let mut int_digits = 0usize;
    let mut leading_zero = false;
    while let Some(c) = chars.next_if(char::is_ascii_digit) {
        if int_digits == 0 && c == '0' {
            leading_zero = true;
        }
        int_digits = int_digits.saturating_add(1);
    }
    if int_digits == 0 {
        return Err(ParseErrorKind::InvalidNumber("expected a digit"));
    }
    if leading_zero && int_digits > 1 {
        return Err(ParseErrorKind::InvalidNumber(
            "leading zeros are not allowed",
        ));
    }
    let mut is_float = false;
    if chars.next_if_eq(&'.').is_some() {
        is_float = true;
        if chars.next_if(char::is_ascii_digit).is_none() {
            return Err(ParseErrorKind::InvalidNumber("expected a digit after '.'"));
        }
        while chars.next_if(char::is_ascii_digit).is_some() {}
    }
    if chars.next_if(|c| matches!(c, 'e' | 'E')).is_some() {
        is_float = true;
        let _ = chars.next_if(|c| matches!(c, '+' | '-'));
        if chars.next_if(char::is_ascii_digit).is_none() {
            return Err(ParseErrorKind::InvalidNumber(
                "expected a digit in the exponent",
            ));
        }
        while chars.next_if(char::is_ascii_digit).is_some() {}
    }
    if chars.next().is_some() {
        return Err(ParseErrorKind::InvalidNumber("unexpected character"));
    }
    if is_float {
        match token.parse::<f64>() {
            Ok(v) if v.is_finite() => Ok(Scalar::Float(v)),
            Ok(_) => Err(ParseErrorKind::FloatOutOfRange),
            Err(_) => Err(ParseErrorKind::InvalidNumber("not a float")),
        }
    } else {
        token
            .parse::<i64>()
            .map(Scalar::Integer)
            .map_err(|_| ParseErrorKind::IntegerOutOfRange)
    }
}

/// `YYYY-MM-DD...` or `HH:MM...` (TOML dates, times and date-times).
fn looks_like_date_time(token: &str) -> bool {
    let b = token.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        b.get(range)
            .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
    };
    (digits(0..4) && b.get(4) == Some(&b'-')) || (digits(0..2) && b.get(2) == Some(&b':'))
}

/// Why a document cannot be written in the subset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerializeError(pub &'static str);

impl fmt::Display for SerializeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "cannot write the document in the TOML subset: {}",
            self.0
        )
    }
}

impl std::error::Error for SerializeError {}

impl Document {
    /// Writes the document in canonical form: root entries, then each table after a blank line; `key = value`
    /// with single spaces; strings escaped with the subset's escapes only; floats in Rust's shortest round-trip
    /// form. The output parses back to an equal document. Fails if the document breaks a rule of the subset.
    pub fn to_toml(&self) -> Result<String, SerializeError> {
        if self.tables.len() > MAX_TABLES {
            return Err(SerializeError("too many tables"));
        }
        let mut out = String::new();
        write_entries(&mut out, &self.root)?;
        for (i, table) in self.tables.iter().enumerate() {
            if !is_bare_key(&table.name) {
                return Err(SerializeError("table name is not a bare key"));
            }
            if self.tables.iter().take(i).any(|t| t.name == table.name) {
                return Err(SerializeError("duplicate table"));
            }
            if self.root.iter().any(|e| e.key == table.name) {
                return Err(SerializeError("table name is a root key"));
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push('[');
            out.push_str(&table.name);
            out.push_str("]\n");
            write_entries(&mut out, &table.entries)?;
        }
        if out.len() > MAX_INPUT_BYTES {
            return Err(SerializeError("output exceeds the input size limit"));
        }
        Ok(out)
    }
}

fn write_entries(out: &mut String, entries: &[Entry]) -> Result<(), SerializeError> {
    if entries.len() > MAX_KEYS_PER_TABLE {
        return Err(SerializeError("too many keys in a table"));
    }
    for (i, entry) in entries.iter().enumerate() {
        if !is_bare_key(&entry.key) {
            return Err(SerializeError("key is not a bare key"));
        }
        if entries.iter().take(i).any(|e| e.key == entry.key) {
            return Err(SerializeError("duplicate key"));
        }
        out.push_str(&entry.key);
        out.push_str(" = ");
        match &entry.value {
            Value::Scalar(s) => write_scalar(out, s)?,
            Value::Array(items) => {
                if items.len() > MAX_ARRAY_LEN {
                    return Err(SerializeError("array too long"));
                }
                if let Some(first) = items.first()
                    && items.iter().any(|s| discriminant(s) != discriminant(first))
                {
                    return Err(SerializeError("mixed-type array"));
                }
                out.push('[');
                for (j, item) in items.iter().enumerate() {
                    if j > 0 {
                        out.push_str(", ");
                    }
                    write_scalar(out, item)?;
                }
                out.push(']');
            }
        }
        out.push('\n');
    }
    Ok(())
}

fn write_scalar(out: &mut String, scalar: &Scalar) -> Result<(), SerializeError> {
    match scalar {
        Scalar::String(s) => write_string(out, s),
        Scalar::Integer(i) => {
            out.push_str(&i.to_string());
            Ok(())
        }
        Scalar::Float(f) => {
            if !f.is_finite() {
                return Err(SerializeError("non-finite float"));
            }
            // Debug prints the shortest representation that parses back to the same bits, always with a '.' or an
            // exponent ("1.0", "1e-7", "1.5e16"), which is valid TOML float syntax.
            out.push_str(&format!("{f:?}"));
            Ok(())
        }
        Scalar::Boolean(b) => {
            out.push_str(if *b { "true" } else { "false" });
            Ok(())
        }
    }
}

/// Writes `s` as a basic string. Fails for control characters that need a `\u` escape and for overlong strings.
pub fn write_string(out: &mut String, s: &str) -> Result<(), SerializeError> {
    if s.len() > MAX_STRING_BYTES {
        return Err(SerializeError("string too long"));
    }
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            '\u{0}'..='\u{1f}' | '\u{7f}' => {
                return Err(SerializeError("control character needs a \\u escape"));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    Ok(())
}

#[cfg(test)]
#[path = "toml_subset_tests.rs"]
mod tests;
