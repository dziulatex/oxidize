//! JSON written the way PHP's `json_encode()` writes it (Symfony's `JsonEncoder` defaults):
//! `/` is escaped as `\/` and every non-ASCII character as a lowercase `\uXXXX` (UTF-16)
//! escape. Any JSON parser reads both forms; matching PHP byte for byte keeps the envelopes
//! Rust writes identical to the ones PHP writes, which makes fixtures and diffs exact.

use std::io;

use serde::Serialize;
use serde_json::ser::{CompactFormatter, Formatter};

/// A `serde_json` formatter with PHP's default escaping.
#[derive(Debug, Default, Clone, Copy)]
pub struct PhpFormatter;

impl Formatter for PhpFormatter {
    fn write_string_fragment<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        let mut start = 0;
        for (i, c) in fragment.char_indices() {
            if c != '/' && c.is_ascii() {
                continue;
            }
            writer.write_all(&fragment.as_bytes()[start..i])?;
            if c == '/' {
                writer.write_all(b"\\/")?;
            } else {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    write!(writer, "\\u{u:04x}")?;
                }
            }
            start = i + c.len_utf8();
        }
        writer.write_all(&fragment.as_bytes()[start..])
    }

    fn write_f64<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        CompactFormatter.write_f64(writer, value)
    }
}

/// Serializes `value` with [`PhpFormatter`].
pub fn to_php_json<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    let mut out = Vec::with_capacity(128);
    let mut ser = serde_json::Serializer::with_formatter(&mut out, PhpFormatter);
    value.serialize(&mut ser)?;
    // The formatter only ever writes ASCII.
    Ok(String::from_utf8(out).expect("PHP-style JSON is ASCII"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn escapes_like_php() {
        let v = serde_json::json!({"a": "pen / ink", "b": "zażółć", "c": "gift \"wrap\"", "d": "😀", "e": 1.0});
        assert_eq!(
            to_php_json(&v).unwrap(),
            r#"{"a":"pen \/ ink","b":"za\u017c\u00f3\u0142\u0107","c":"gift \"wrap\"","d":"\ud83d\ude00","e":1.0}"#
        );
    }

    proptest! {
        #[test]
        fn php_json_parses_back_to_the_same_value(s in any::<String>(), n in any::<i64>()) {
            let v = serde_json::json!({"s": s, "n": n, "list": [s.clone()]});
            let out = to_php_json(&v).unwrap();
            prop_assert!(out.is_ascii());
            prop_assert_eq!(serde_json::from_str::<serde_json::Value>(&out).unwrap(), v);
        }
    }
}
