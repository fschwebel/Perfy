//! In-house JSON values and writer (no serde). Output is ASCII-only: every non-ASCII character and
//! every control character is written as a `\uXXXX` escape, and every string passes through the
//! [`Redactor`] on its way out.

use crate::redact::Redactor;

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    /// Written with at most 3 decimals; non-finite values are written as `null`.
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl From<bool> for Json {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}
impl From<i32> for Json {
    fn from(v: i32) -> Self {
        Self::Int(v.into())
    }
}
impl From<i64> for Json {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}
impl From<u8> for Json {
    fn from(v: u8) -> Self {
        Self::UInt(v.into())
    }
}
impl From<u16> for Json {
    fn from(v: u16) -> Self {
        Self::UInt(v.into())
    }
}
impl From<u32> for Json {
    fn from(v: u32) -> Self {
        Self::UInt(v.into())
    }
}
impl From<u64> for Json {
    fn from(v: u64) -> Self {
        Self::UInt(v)
    }
}
impl From<usize> for Json {
    fn from(v: usize) -> Self {
        Self::UInt(v as u64)
    }
}
impl From<f64> for Json {
    fn from(v: f64) -> Self {
        Self::Num(v)
    }
}
impl From<&str> for Json {
    fn from(v: &str) -> Self {
        Self::Str(v.to_owned())
    }
}
impl From<String> for Json {
    fn from(v: String) -> Self {
        Self::Str(v)
    }
}
impl<T: Into<Json>> From<Option<T>> for Json {
    fn from(v: Option<T>) -> Self {
        v.map_or(Self::Null, Into::into)
    }
}
impl<T: Into<Json>> From<Vec<T>> for Json {
    fn from(v: Vec<T>) -> Self {
        Self::Arr(v.into_iter().map(Into::into).collect())
    }
}

/// Builds an object from `(key, value)` pairs.
pub fn obj<const N: usize>(pairs: [(&str, Json); N]) -> Json {
    Json::Obj(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

/// `0x` + 8 upper-case hex digits.
pub fn hex32(v: u32) -> Json {
    Json::Str(format!("0x{v:08X}"))
}

fn escape_into(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
        }
    }
    out.push('"');
}

fn number_into(v: f64, out: &mut String) {
    // The rounding itself overflows to infinity above about 1.8e305 (SG1-F13): check its result too.
    let rounded = (v * 1000.0).round() / 1000.0;
    if !v.is_finite() || !rounded.is_finite() {
        out.push_str("null");
        return;
    }
    // `{}` never uses an exponent and prints -0 as "-0", which is valid JSON.
    out.push_str(&format!("{rounded}"));
}

fn is_scalar(v: &Json) -> bool {
    !matches!(v, Json::Arr(_) | Json::Obj(_))
}

fn write_into(v: &Json, r: &Redactor, depth: usize, out: &mut String) {
    let pad = |out: &mut String, d: usize| {
        out.push('\n');
        for _ in 0..d {
            out.push_str("  ");
        }
    };
    match v {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Int(i) => out.push_str(&i.to_string()),
        Json::UInt(u) => out.push_str(&u.to_string()),
        Json::Num(f) => number_into(*f, out),
        Json::Str(s) => escape_into(&r.apply(s), out),
        Json::Arr(items) if items.is_empty() => out.push_str("[]"),
        Json::Arr(items) if items.iter().all(is_scalar) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_into(item, r, depth + 1, out);
            }
            out.push(']');
        }
        Json::Arr(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                pad(out, depth + 1);
                write_into(item, r, depth + 1, out);
            }
            pad(out, depth);
            out.push(']');
        }
        Json::Obj(pairs) if pairs.is_empty() => out.push_str("{}"),
        Json::Obj(pairs) => {
            out.push('{');
            for (i, (k, item)) in pairs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                pad(out, depth + 1);
                escape_into(&r.apply(k), out);
                out.push_str(": ");
                write_into(item, r, depth + 1, out);
            }
            pad(out, depth);
            out.push('}');
        }
    }
}

/// The document as indented, ASCII-only JSON text with a final newline.
pub fn to_string(v: &Json, r: &Redactor) -> String {
    let mut out = String::new();
    write_into(v, r, 0, &mut out);
    out.push('\n');
    out
}

/// Minimal JSON syntax check used by the tests (objects, arrays, strings, numbers, literals).
#[cfg(test)]
pub fn is_valid(text: &str) -> bool {
    fn ws(b: &[u8], mut i: usize) -> usize {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        i
    }
    fn value(b: &[u8], i: usize, depth: usize) -> Option<usize> {
        if depth > 64 {
            return None;
        }
        let i = ws(b, i);
        match *b.get(i)? {
            b'{' => {
                let mut i = ws(b, i + 1);
                if b.get(i) == Some(&b'}') {
                    return Some(i + 1);
                }
                loop {
                    i = string(b, ws(b, i))?;
                    i = ws(b, i);
                    if b.get(i) != Some(&b':') {
                        return None;
                    }
                    i = ws(b, value(b, i + 1, depth + 1)?);
                    match b.get(i)? {
                        b',' => i += 1,
                        b'}' => return Some(i + 1),
                        _ => return None,
                    }
                }
            }
            b'[' => {
                let mut i = ws(b, i + 1);
                if b.get(i) == Some(&b']') {
                    return Some(i + 1);
                }
                loop {
                    i = ws(b, value(b, i, depth + 1)?);
                    match b.get(i)? {
                        b',' => i += 1,
                        b']' => return Some(i + 1),
                        _ => return None,
                    }
                }
            }
            b'"' => string(b, i),
            b't' => b[i..].starts_with(b"true").then_some(i + 4),
            b'f' => b[i..].starts_with(b"false").then_some(i + 5),
            b'n' => b[i..].starts_with(b"null").then_some(i + 4),
            _ => {
                let start = i;
                let mut j = i;
                while j < b.len() && (b[j].is_ascii_digit() || b"+-.eE".contains(&b[j])) {
                    j += 1;
                }
                std::str::from_utf8(&b[start..j])
                    .ok()?
                    .parse::<f64>()
                    .ok()?;
                Some(j)
            }
        }
    }
    fn string(b: &[u8], i: usize) -> Option<usize> {
        if b.get(i) != Some(&b'"') {
            return None;
        }
        let mut i = i + 1;
        loop {
            match *b.get(i)? {
                b'"' => return Some(i + 1),
                b'\\' => i += 2,
                c if c < 0x20 => return None,
                _ => i += 1,
            }
        }
    }
    let b = text.as_bytes();
    value(b, 0, 0).is_some_and(|end| ws(b, end) == b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Redactor {
        Redactor::new(&[])
    }

    #[test]
    fn strings_are_escaped_to_ascii() {
        let s = to_string(&Json::from("a\"b\\c\n\u{1}é😀"), &plain());
        assert_eq!(s, "\"a\\\"b\\\\c\\n\\u0001\\u00e9\\ud83d\\ude00\"\n");
        assert!(s.is_ascii());
    }

    #[test]
    fn numbers_are_rounded_and_non_finite_is_null() {
        let v = Json::Arr(vec![
            1.23456.into(),
            f64::NAN.into(),
            f64::INFINITY.into(),
            (-2i64).into(),
        ]);
        assert_eq!(to_string(&v, &plain()), "[1.235, null, null, -2]\n");
    }

    /// Regression (SG1-F13): a finite value whose rounding overflows is written as null, never `inf`.
    #[test]
    fn huge_finite_values_stay_valid_json() {
        let v = Json::Arr(vec![
            1.8e306.into(),
            (-f64::MAX).into(),
            f64::MAX.into(),
            1e300.into(),
            f64::MIN_POSITIVE.into(),
        ]);
        let text = to_string(&v, &plain());
        assert!(is_valid(&text), "{text}");
        assert!(text.starts_with("[null, null, null, 1"), "{text}");
        assert!(!text.contains("inf"), "{text}");
    }

    #[test]
    fn nested_documents_are_valid_json() {
        let v = obj([
            ("source", "pdh.memory".into()),
            ("ok", true.into()),
            ("error", Json::Null),
            (
                "values",
                Json::Arr(vec![obj([("min", 1.5.into()), ("max", 2u32.into())])]),
            ),
            ("empty", Json::Obj(vec![])),
            ("list", Json::Arr(vec![])),
        ]);
        let text = to_string(&v, &plain());
        assert!(is_valid(&text), "{text}");
        assert!(text.contains("\"source\": \"pdh.memory\""));
    }

    #[test]
    fn the_validator_rejects_broken_text() {
        assert!(!is_valid("{\"a\": }"));
        assert!(!is_valid("[1, 2"));
        assert!(!is_valid("\"raw\ncontrol\""));
        assert!(is_valid(" {\"a\": [true, false, null, -1.5e3]} "));
    }

    #[test]
    fn writer_applies_redaction_to_keys_and_values() {
        let r = Redactor::new(&["SecretHost".to_owned()]);
        let v = obj([("secrethost", "path of SECRETHOST here".into())]);
        let text = to_string(&v, &r);
        assert!(!text.to_ascii_lowercase().contains("secrethost"), "{text}");
    }
}
