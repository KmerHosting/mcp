//! JavaScript value semantics the TypeScript CLI relied on implicitly.
//!
//! The Node CLI parsed every response into JavaScript values, printed them with `JSON.stringify` or
//! `String(value)` and sent request bodies through `JSON.stringify`. To print the same bytes, this
//! module reproduces those operations: numbers are printed the way JavaScript prints them
//! (`6000000.0` becomes `6000000`, `1e21` becomes `1e+21`), object keys that are array indices come
//! first in ascending order, as in every JavaScript engine, strings are measured, sliced and padded
//! in UTF-16 code units, and `Number(string)` and `String.prototype.trim` follow ECMAScript.

use serde_json::Value;

/// `JSON.stringify(value)` for a parsed JSON value.
pub fn stringify(value: &Value) -> String {
    let mut out = String::new();
    write(value, &mut out);
    out
}

fn write(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.is_finite() => out.push_str(&number(f)),
            _ => out.push_str("null"),
        },
        Value::String(s) => out.push_str(&serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, key) in ordered_keys(map).into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).unwrap_or_else(|_| "\"\"".into()));
                out.push(':');
                write(&map[key], out);
            }
            out.push('}');
        }
    }
}

/// An array index as JavaScript defines it: the canonical decimal form of an integer below 2^32 - 1.
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || (key.len() > 1 && key.starts_with('0')) || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<u64>().ok().filter(|n| *n < u32::MAX as u64).map(|n| n as u32)
}

/// Own property order of a JavaScript object: array indices ascending, then the other keys in insertion order.
pub fn ordered_keys(map: &serde_json::Map<String, Value>) -> Vec<&String> {
    let mut indices: Vec<(u32, &String)> = map.keys().filter_map(|k| array_index(k).map(|n| (n, k))).collect();
    indices.sort_by_key(|(n, _)| *n);
    let mut keys: Vec<&String> = indices.into_iter().map(|(_, k)| k).collect();
    keys.extend(map.keys().filter(|k| array_index(k).is_none()));
    keys
}

/// `Number.prototype.toString()` for a finite number (ECMAScript Number::toString, radix 10).
pub fn number(f: f64) -> String {
    if f == 0.0 {
        return "0".into();
    }
    if !f.is_finite() {
        return if f.is_nan() {
            "NaN".into()
        } else if f > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    // Rust's `{:e}` prints the shortest digits that round-trip, as JavaScript does.
    let formatted = format!("{:e}", f.abs());
    let (mantissa, exponent) = formatted.split_once('e').unwrap_or((&formatted, "0"));
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let k = digits.len() as i32;
    let n = exponent + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let sign = if e >= 0 { "+" } else { "-" };
        if k == 1 {
            format!("{digits}e{sign}{}", e.abs())
        } else {
            format!("{}.{}e{sign}{}", &digits[..1], &digits[1..], e.abs())
        }
    };
    if f < 0.0 { format!("-{body}") } else { body }
}

/// `String(value)` (and `${value}` in a template literal) for a parsed JSON value.
pub fn string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| if item.is_null() { String::new() } else { string(item) })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// JavaScript truthiness of a value that may be missing (`undefined`).
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

/// `JSON.stringify(value, null, 2)` for a parsed JSON value.
pub fn stringify_pretty(value: &Value) -> String {
    let mut out = String::new();
    write_pretty(value, 0, &mut out);
    out
}

fn write_pretty(value: &Value, depth: usize, out: &mut String) {
    let inner = "  ".repeat(depth + 1);
    match value {
        Value::Array(items) if !items.is_empty() => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&inner);
                write_pretty(item, depth + 1, out);
            }
            out.push('\n');
            out.push_str(&"  ".repeat(depth));
            out.push(']');
        }
        Value::Object(map) if !map.is_empty() => {
            out.push_str("{\n");
            for (i, key) in ordered_keys(map).into_iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&inner);
                out.push_str(&serde_json::to_string(key).unwrap_or_else(|_| "\"\"".into()));
                out.push_str(": ");
                write_pretty(&map[key], depth + 1, out);
            }
            out.push('\n');
            out.push_str(&"  ".repeat(depth));
            out.push('}');
        }
        other => write(other, out),
    }
}

/// `value.key` for a value that may be missing: the property of an object, `undefined` otherwise.
///
/// Strings, numbers, booleans and arrays have none of the properties the CLI reads. Reading a
/// property of `null` or `undefined` throws in JavaScript; callers that need that use [`read`].
pub fn prop<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    match value {
        Some(Value::Object(map)) => map.get(key),
        _ => None,
    }
}

/// `value.key` with JavaScript's `TypeError` when `value` is `null` or `undefined` (Node's wording).
pub fn read<'a>(value: Option<&'a Value>, key: &str) -> Result<Option<&'a Value>, String> {
    match value {
        None => Err(format!("Cannot read properties of undefined (reading '{key}')")),
        Some(Value::Null) => Err(format!("Cannot read properties of null (reading '{key}')")),
        other => Ok(prop(other, key)),
    }
}

/// `value ?? fallback` where JSON `null` and a missing value are both nullish.
pub fn nullish(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null())
}

/// Length of a string in UTF-16 code units (`string.length`).
pub fn length(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `string.slice(0, max)` as it reaches a UTF-8 terminal: at most `max` UTF-16 code units. When the
/// cut falls inside a surrogate pair, the lone half Node writes out becomes U+FFFD and still counts
/// as one unit. Returns the slice and its length in UTF-16 units.
pub fn slice(s: &str, max: usize) -> (String, usize) {
    let mut units = 0;
    let mut out = String::new();
    for c in s.chars() {
        let width = c.len_utf16();
        if units + width > max {
            if units < max {
                out.push('\u{FFFD}');
                units += 1;
            }
            break;
        }
        out.push(c);
        units += width;
    }
    (out, units)
}

/// `string.padEnd(width)` for a string of `len` UTF-16 units.
pub fn pad_end(s: &str, len: usize, width: usize) -> String {
    format!("{s}{}", " ".repeat(width.saturating_sub(len)))
}

/// White space and line terminators as `String.prototype.trim` and `Number()` define them.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{A}' | '\u{B}' | '\u{C}' | '\u{D}' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `String.prototype.trim`.
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

/// `Number(string)` (ECMAScript StringToNumber): `NaN` when the text is not a number.
pub fn to_number(s: &str) -> f64 {
    let s = trim(s);
    if s.is_empty() {
        return 0.0;
    }
    let radix = match s.get(..2) {
        Some("0x" | "0X") => Some(16),
        Some("0o" | "0O") => Some(8),
        Some("0b" | "0B") => Some(2),
        _ => None,
    };
    if let Some(radix) = radix {
        let digits = &s[2..];
        if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
            return f64::NAN;
        }
        return match u128::from_str_radix(digits, radix) {
            Ok(n) => n as f64,
            Err(_) => digits
                .chars()
                .fold(0.0, |acc, c| acc * radix as f64 + c.to_digit(radix).unwrap_or(0) as f64),
        };
    }
    let (sign, unsigned) = match s.as_bytes()[0] {
        b'+' => (1.0, &s[1..]),
        b'-' => (-1.0, &s[1..]),
        _ => (1.0, s),
    };
    if unsigned == "Infinity" {
        return sign * f64::INFINITY;
    }
    if !is_decimal_literal(unsigned) {
        return f64::NAN;
    }
    unsigned.parse::<f64>().map(|n| sign * n).unwrap_or(f64::NAN)
}

/// StrUnsignedDecimalLiteral without `Infinity`: `1`, `1.`, `.5`, `1.5e-3`.
fn is_decimal_literal(s: &str) -> bool {
    let (mantissa, exponent) = match s.find(['e', 'E']) {
        Some(at) => (&s[..at], Some(&s[at + 1..])),
        None => (s, None),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || !digits(frac) || (int.is_empty() && frac.is_empty()) {
        return false;
    }
    match exponent {
        None => true,
        Some(e) => {
            let e = e.strip_prefix(['+', '-']).unwrap_or(e);
            !e.is_empty() && digits(e)
        }
    }
}

/// A number as `JSON.stringify` writes it into a request body: `null` when it is not finite.
pub fn number_value(n: f64) -> Value {
    serde_json::Number::from_f64(n).map(Value::Number).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prints_numbers_like_javascript() {
        let cases = [
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (6_000_000.0, "6000000"),
            (12.5, "12.5"),
            (-1.25, "-1.25"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e21, "1e+21"),
            (1.5e21, "1.5e+21"),
            (1e20, "100000000000000000000"),
            (1e300, "1e+300"),
            (0.000001, "0.000001"),
            (0.0000001, "1e-7"),
            (1.5e-7, "1.5e-7"),
            (123456789.125, "123456789.125"),
            (9007199254740993.0, "9007199254740992"),
        ];
        for (input, expected) in cases {
            assert_eq!(number(input), expected, "{input}");
        }
    }

    #[test]
    fn stringifies_like_json_stringify() {
        let value: Value = serde_json::from_str(r#"{"b":1.0,"10":true,"a":[null,"x\u0001\n"],"2":{"z":6000000.0},"01":0}"#).unwrap();
        assert_eq!(
            stringify(&value),
            r#"{"2":{"z":6000000},"10":true,"b":1,"a":[null,"x\u0001\n"],"01":0}"#
        );
        assert_eq!(stringify(&json!("é/\u{2028}")), "\"é/\u{2028}\"");
    }

    #[test]
    fn converts_like_string_and_truthiness() {
        assert_eq!(string(&json!([1, null, "a"])), "1,,a");
        assert_eq!(string(&json!({ "a": 1 })), "[object Object]");
        assert!(!truthy(Some(&json!(""))) && !truthy(Some(&json!(0))) && !truthy(None) && truthy(Some(&json!([]))));
    }

    #[test]
    fn slices_and_pads_utf16_units() {
        assert_eq!(slice("abc", 2), ("ab".into(), 2));
        assert_eq!(slice("a😀b", 2), ("a\u{FFFD}".into(), 2));
        assert_eq!(slice("a😀b", 3), ("a😀".into(), 3));
        assert_eq!(length("é😀"), 3);
        assert_eq!(pad_end("é😀", 3, 5), "é😀  ");
    }

    #[test]
    fn pretty_prints_like_json_stringify_with_two_spaces() {
        let value: Value = serde_json::from_str(r#"{"b":[1.0,{},[]],"1":{"x":null}}"#).unwrap();
        assert_eq!(
            stringify_pretty(&value),
            "{\n  \"1\": {\n    \"x\": null\n  },\n  \"b\": [\n    1,\n    {},\n    []\n  ]\n}"
        );
        assert_eq!(stringify_pretty(&json!([])), "[]");
        assert_eq!(stringify_pretty(&json!("a")), "\"a\"");
    }

    #[test]
    fn converts_strings_to_numbers_like_number() {
        let cases = [
            ("3", 3.0),
            (" 6\n", 6.0),
            ("", 0.0),
            ("  ", 0.0),
            ("0x1f", 31.0),
            ("0b11", 3.0),
            ("0o17", 15.0),
            ("1e1", 10.0),
            (".5", 0.5),
            ("5.", 5.0),
            ("+12", 12.0),
            ("-1.5", -1.5),
            ("Infinity", f64::INFINITY),
            ("-Infinity", f64::NEG_INFINITY),
        ];
        for (input, expected) in cases {
            assert_eq!(to_number(input), expected, "{input:?}");
        }
        for input in [
            "abc", "1_000", "0x", "-0x1", "inf", "NaN", "1e", ".", "1.2.3", "infinity", "\u{85}1",
        ] {
            assert!(to_number(input).is_nan(), "{input:?}");
        }
        assert_eq!(trim("\u{FEFF} a \u{3000}"), "a");
        assert_eq!(trim("\u{85}a"), "\u{85}a");
    }

    #[test]
    fn reads_properties_like_javascript() {
        let value = json!({ "a": { "b": 1 }, "s": "x" });
        assert_eq!(prop(Some(&value), "a"), Some(&json!({ "b": 1 })));
        assert_eq!(prop(Some(&json!("abc")), "length"), None);
        assert_eq!(
            read(None, "data").unwrap_err(),
            "Cannot read properties of undefined (reading 'data')"
        );
        assert_eq!(
            read(Some(&Value::Null), "error").unwrap_err(),
            "Cannot read properties of null (reading 'error')"
        );
        assert_eq!(nullish(Some(&Value::Null)), None);
        assert_eq!(number_value(f64::INFINITY), Value::Null);
    }
}
