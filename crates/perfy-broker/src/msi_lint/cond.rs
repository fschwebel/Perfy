//! A Windows Installer condition evaluator for the lint's scenario checks (item 211): the subset the package's
//! conditions use, evaluated over a property map and the feature states, so the lint can state what a scenario shows
//! (a first install on any CPU vendor has Install enabled; a vendor text shows on that vendor's CPU only) instead of
//! comparing condition strings only. The real engine's evaluation of the same rows is
//! `scripts/dev/msi-sdk-dialog.ps1`.
//!
//! Grammar (Windows Installer "Conditional Statement Syntax", the part used here): `OR` of `AND` of factors; a factor
//! is `NOT` factor, a parenthesised expression, or a value with an optional comparison. Values: a property name (its
//! text, empty when unset), `&Feature` (action state) and `!Feature` (installed state) as integers (-1 when
//! unknown), a quoted string, an integer. Operators: `=`, `<>`, `<`, `>`, `<=`, `>=`, `<<` (starts with), `>>`
//! (ends with), `><` (contains), and the `~` forms that ignore case. Two integers compare as numbers, an integer and
//! a text holding an integer too; otherwise as text, and an integer compared with another text is false (`<>`:
//! true), as the engine does. A property alone is true when it has a value, "0" included; an integer literal alone
//! when it is not 0 (measured with the engine's `Session.EvaluateCondition`, 2026-11-10). Anything else is an error, so a condition the lint cannot read
//! fails the lint instead of passing it.

use std::collections::BTreeMap;

/// The state a condition is evaluated in: properties and feature states.
#[derive(Debug, Clone, Default)]
pub struct State {
    pub properties: BTreeMap<String, String>,
    /// `&Feature`: the action (request) state.
    pub action: BTreeMap<String, i32>,
    /// `!Feature`: the installed state.
    pub installed: BTreeMap<String, i32>,
}

impl State {
    pub fn set(&mut self, name: &str, value: &str) {
        self.properties.insert(name.to_owned(), value.to_owned());
    }

    fn property(&self, name: &str) -> String {
        self.properties.get(name).cloned().unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word(String),
    Feature(char, String),
    Text(String),
    Int(i64),
    Op(String),
    Open,
    Close,
}

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        if c.is_whitespace() {
            i += 1;
        } else if c == '(' {
            out.push(Token::Open);
            i += 1;
        } else if c == ')' {
            out.push(Token::Close);
            i += 1;
        } else if c == '"' {
            let end = chars
                .iter()
                .skip(i + 1)
                .position(|&d| d == '"')
                .ok_or_else(|| format!("unterminated string in {text:?}"))?;
            out.push(Token::Text(chars.iter().skip(i + 1).take(end).collect()));
            i += end + 2;
        } else if c == '&' || c == '!' {
            let name: String = chars
                .iter()
                .skip(i + 1)
                .take_while(|d| d.is_ascii_alphanumeric() || **d == '_' || **d == '.')
                .collect();
            if name.is_empty() {
                return Err(format!("{c} without a feature name in {text:?}"));
            }
            i += 1 + name.chars().count();
            out.push(Token::Feature(c, name));
        } else if c.is_ascii_digit()
            || (c == '-' && chars.get(i + 1).is_some_and(char::is_ascii_digit))
        {
            let digits: String = chars
                .iter()
                .skip(i)
                .enumerate()
                .take_while(|(k, d)| d.is_ascii_digit() || (*k == 0 && **d == '-'))
                .map(|(_, d)| *d)
                .collect();
            i += digits.chars().count();
            out.push(Token::Int(
                digits
                    .parse()
                    .map_err(|e| format!("{digits:?} in {text:?}: {e}"))?,
            ));
        } else if c.is_ascii_alphabetic() || c == '_' {
            let word: String = chars
                .iter()
                .skip(i)
                .take_while(|d| d.is_ascii_alphanumeric() || **d == '_' || **d == '.')
                .collect();
            i += word.chars().count();
            out.push(Token::Word(word));
        } else if "~=<>".contains(c) {
            let op: String = chars
                .iter()
                .skip(i)
                .take_while(|d| "~=<>".contains(**d))
                .collect();
            i += op.chars().count();
            out.push(Token::Op(op));
        } else {
            return Err(format!("unexpected {c:?} in {text:?}"));
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Int(i64),
    Text(String),
}

impl Value {
    fn truth(&self) -> bool {
        match self {
            Value::Int(n) => *n != 0,
            Value::Text(t) => !t.is_empty(),
        }
    }
}

struct Parser<'a> {
    tokens: Vec<Token>,
    at: usize,
    state: &'a State,
    text: &'a str,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn next(&mut self) -> Option<Token> {
        let t = self.tokens.get(self.at).cloned();
        self.at += 1;
        t
    }

    fn keyword(&self, word: &str) -> bool {
        matches!(self.peek(), Some(Token::Word(w)) if w.eq_ignore_ascii_case(word))
    }

    fn expression(&mut self) -> Result<bool, String> {
        let mut value = self.conjunction()?;
        while self.keyword("OR") {
            self.at += 1;
            let right = self.conjunction()?;
            value = value || right;
        }
        Ok(value)
    }

    fn conjunction(&mut self) -> Result<bool, String> {
        let mut value = self.factor()?;
        while self.keyword("AND") {
            self.at += 1;
            let right = self.factor()?;
            value = value && right;
        }
        Ok(value)
    }

    fn factor(&mut self) -> Result<bool, String> {
        if self.keyword("NOT") {
            self.at += 1;
            return Ok(!self.factor()?);
        }
        if self.peek() == Some(&Token::Open) {
            self.at += 1;
            let value = self.expression()?;
            if self.next() != Some(Token::Close) {
                return Err(format!("missing ) in {:?}", self.text));
            }
            return Ok(value);
        }
        // A property alone is true when it has a value, whatever the value ("0" included; measured with the engine's
        // Session.EvaluateCondition, 2026-11-10); an integer literal alone is true when it is not 0.
        let property = match self.peek() {
            Some(Token::Word(w)) => Some(self.state.property(w)),
            _ => None,
        };
        let left = self.value()?;
        let Some(Token::Op(op)) = self.peek().cloned() else {
            return Ok(match property {
                Some(text) => !text.is_empty(),
                None => left.truth(),
            });
        };
        self.at += 1;
        let right = self.value()?;
        compare(&left, &op, &right).ok_or_else(|| format!("operator {op:?} in {:?}", self.text))
    }

    fn value(&mut self) -> Result<Value, String> {
        match self.next() {
            Some(Token::Int(n)) => Ok(Value::Int(n)),
            Some(Token::Text(t)) => Ok(Value::Text(t)),
            Some(Token::Feature(kind, name)) => {
                let map = if kind == '&' {
                    &self.state.action
                } else {
                    &self.state.installed
                };
                Ok(Value::Int(i64::from(map.get(&name).copied().unwrap_or(-1))))
            }
            Some(Token::Word(w))
                if !["AND", "OR", "NOT"]
                    .iter()
                    .any(|k| w.eq_ignore_ascii_case(k)) =>
            {
                let text = self.state.property(&w);
                // A property whose text is an integer compares as one (the engine's rule).
                Ok(match text.parse::<i64>() {
                    Ok(n) if !text.is_empty() => Value::Int(n),
                    _ => Value::Text(text),
                })
            }
            other => Err(format!(
                "expected a value, found {other:?} in {:?}",
                self.text
            )),
        }
    }
}

fn text_against_integer(op: &str) -> Option<bool> {
    match op {
        "<>" => Some(true),
        "=" | "<" | ">" | "<=" | ">=" | "<<" | ">>" | "><" => Some(false),
        _ => None,
    }
}

fn compare_ints(a: i64, op: &str, b: i64) -> Option<bool> {
    Some(match op {
        "=" => a == b,
        "<>" => a != b,
        "<" => a < b,
        ">" => a > b,
        "<=" => a <= b,
        ">=" => a >= b,
        _ => return None,
    })
}

fn compare(left: &Value, op: &str, right: &Value) -> Option<bool> {
    let (fold, op) = match op.strip_prefix('~') {
        Some(rest) => (true, rest),
        None => (false, op),
    };
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => Some(match op {
            "=" => a == b,
            "<>" => a != b,
            "<" => a < b,
            ">" => a > b,
            "<=" => a <= b,
            ">=" => a >= b,
            _ => return None,
        }),
        (Value::Text(a), Value::Text(b)) => {
            let (a, b) = if fold {
                (a.to_ascii_lowercase(), b.to_ascii_lowercase())
            } else {
                (a.clone(), b.clone())
            };
            Some(match op {
                "=" => a == b,
                "<>" => a != b,
                "<" => a < b,
                ">" => a > b,
                "<=" => a <= b,
                ">=" => a >= b,
                "<<" => a.starts_with(&b),
                ">>" => a.ends_with(&b),
                "><" => a.contains(&b),
                _ => return None,
            })
        }
        // An integer against a text: the text is compared as an integer when it is one (the engine's
        // `NUM = "22000"` holds); otherwise only inequality holds.
        (Value::Int(a), Value::Text(t)) => match t.trim().parse::<i64>() {
            Ok(b) => compare_ints(*a, op, b),
            Err(_) => text_against_integer(op),
        },
        (Value::Text(t), Value::Int(b)) => match t.trim().parse::<i64>() {
            Ok(a) => compare_ints(a, op, *b),
            Err(_) => text_against_integer(op),
        },
    }
}

/// Evaluates `text` in `state`; an empty condition is true (the engine's rule for an empty Condition column).
pub fn eval(text: &str, state: &State) -> Result<bool, String> {
    if text.trim().is_empty() {
        return Ok(true);
    }
    let mut parser = Parser {
        tokens: tokens(text)?,
        at: 0,
        state,
        text,
    };
    let value = parser.expression()?;
    if parser.at != parser.tokens.len() {
        return Err(format!("trailing text in {text:?}"));
    }
    Ok(value)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn state(props: &[(&str, &str)]) -> State {
        let mut s = State::default();
        for (k, v) in props {
            s.set(k, v);
        }
        s.action.insert("Broker".into(), 3);
        s.installed.insert("FrameTiming".into(), 3);
        s
    }

    #[test]
    fn the_package_operators_evaluate_as_the_engine_documents() {
        let s = state(&[
            ("PERFY_CPU_VENDOR", "AuthenticAMD"),
            ("UserSID", "S-1-12-1-1-2-3-4"),
            ("PERFY_OS_BUILD", "26100"),
            ("REMOVE", "All"),
            ("APPROVAL", "#2"),
            ("ZERO", "0"),
            ("SIDA", "S-1-5-21-1-2-3-1001"),
            ("SIDB", "S-1-5-21-1-2-3-1001"),
            ("SIDC", "S-1-5-21-1-2-3-1002"),
        ]);
        for (condition, want) in [
            (r#"PERFY_CPU_VENDOR="AuthenticAMD""#, true),
            (r#"PERFY_CPU_VENDOR="GenuineIntel""#, false),
            (r#"NOT PERFY_CPU_VENDOR="AuthenticAMD""#, false),
            (r#"UserSID << "S-1-5-21-" OR UserSID << "S-1-12-1-""#, true),
            ("PERFY_OS_BUILD >= 22000", true),
            ("PERFY_OS_BUILD >= 30000", false),
            (r#"REMOVE~="ALL""#, true),
            (r#"REMOVE="ALL""#, false),
            ("(&Broker=3) AND NOT (!Broker=3)", true),
            ("(!FrameTiming=3) AND (&FrameTiming=3)", false),
            ("UNSET", false),
            ("NOT UNSET AND (PERFY_CPU_VENDOR OR UNSET)", true),
            (r##"NOT APPROVAL="#2""##, false),
            (r##"NOT UNSET="#2""##, true),
            // Measured with the engine (Session.EvaluateCondition, 2026-11-10): a property alone is true with any value,
            // "0" included; an integer property compares with a quoted integer; two properties compare by value.
            ("ZERO", true),
            ("NOT ZERO", false),
            ("ZERO = 0", true),
            (r#"PERFY_OS_BUILD = "26100""#, true),
            ("SIDA=SIDB", true),
            ("SIDA=SIDC", false),
            ("", true),
        ] {
            assert_eq!(eval(condition, &s), Ok(want), "{condition}");
        }
    }

    #[test]
    fn a_condition_it_cannot_read_is_an_error() {
        let s = State::default();
        for bad in ["(A", "A ?= B", "\"open", "A AND", "& = 1", "A B"] {
            assert!(eval(bad, &s).is_err(), "{bad}");
        }
    }
}
