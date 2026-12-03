//! The one PHP `serialize()` shape the Redis transport meets: a string.
//!
//! Symfony's Redis transport sets phpredis' `OPT_SERIALIZER` to `serializer` (default
//! `1` = `Redis::SERIALIZER_PHP`), so stream entry values are stored as `s:<bytes>:"<json>";`.
//! With `?serializer=0` they are stored raw.

/// `serialize($s)` for a string.
pub fn serialize_string(s: &str) -> String {
    format!("s:{}:\"{}\";", s.len(), s)
}

/// `unserialize()` of a serialized string; `None` if `data` is not one (phpredis then hands
/// out the raw value, and so does the transport).
pub fn unserialize_string(data: &[u8]) -> Option<&[u8]> {
    let rest = data.strip_prefix(b"s:")?;
    let colon = rest.iter().position(|&b| b == b':')?;
    let len: usize = std::str::from_utf8(&rest[..colon]).ok()?.parse().ok()?;
    let body = rest[colon + 1..].strip_prefix(b"\"")?;
    if body.len() != len + 2 || &body[len..] != b"\";" {
        return None;
    }
    Some(&body[..len])
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn matches_php() {
        // php -r 'echo serialize("zażółć \"x\"");'
        assert_eq!(serialize_string("zażółć \"x\""), "s:14:\"zażółć \"x\"\";");
        assert_eq!(unserialize_string(b"s:0:\"\";"), Some(&b""[..]));
        assert_eq!(unserialize_string(b"{\"body\":1}"), None);
        assert_eq!(unserialize_string(b"s:5:\"abc\";"), None);
        assert_eq!(unserialize_string(b"s:3:\"abc\"x"), None);
        assert_eq!(unserialize_string(b"i:5;"), None);
    }

    proptest! {
        #[test]
        fn roundtrip(s in any::<String>()) {
            let ser = serialize_string(&s);
            prop_assert_eq!(unserialize_string(ser.as_bytes()), Some(s.as_bytes()));
        }
    }
}
