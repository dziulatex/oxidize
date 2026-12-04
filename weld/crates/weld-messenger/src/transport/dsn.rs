//! Transport DSNs, parsed the way Symfony's transport factories read them.

use std::collections::BTreeMap;

use crate::error::{MessengerError, Result};

/// A parsed DSN: `scheme://[user[:pass]@]host[:port][/path][?query]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dsn {
    pub scheme: String,
    pub user: Option<String>,
    pub password: Option<String>,
    pub host: String,
    pub port: Option<u16>,
    /// Path segments without empty ones (`/stream/group` → `["stream", "group"]`).
    pub path: Vec<String>,
    pub options: BTreeMap<String, String>,
}

impl Dsn {
    pub fn parse(dsn: &str) -> Result<Dsn> {
        let (scheme, rest) = dsn
            .split_once("://")
            .ok_or_else(|| MessengerError::config(format!("The DSN \"{dsn}\" has no scheme.")))?;
        let (rest, query) = match rest.split_once('?') {
            Some((r, q)) => (r, Some(q)),
            None => (rest, None),
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let (userinfo, hostport) = match authority.rsplit_once('@') {
            Some((u, h)) => (Some(u), h),
            None => (None, authority),
        };
        let (user, password) = match userinfo {
            Some(u) => match u.split_once(':') {
                Some((u, p)) => (non_empty(decode(u)), Some(decode(p))),
                None => (non_empty(decode(u)), None),
            },
            None => (None, None),
        };
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                let port = p.parse().map_err(|_| {
                    MessengerError::config(format!("Invalid port in DSN \"{dsn}\"."))
                })?;
                (h.to_owned(), Some(port))
            }
            _ => (hostport.to_owned(), None),
        };
        let mut options = BTreeMap::new();
        for pair in query.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            options.insert(decode(k), decode(v));
        }
        Ok(Dsn {
            scheme: scheme.to_owned(),
            user,
            password,
            host,
            port,
            path: path
                .split('/')
                .filter(|s| !s.is_empty())
                .map(decode)
                .collect(),
            options,
        })
    }

    /// An option from the query string, or from `extra` (DSN wins, like Symfony).
    pub fn option<'a>(&'a self, key: &str, extra: &'a BTreeMap<String, String>) -> Option<&'a str> {
        self.options
            .get(key)
            .or_else(|| extra.get(key))
            .map(String::as_str)
    }
}

/// PHP's `filter_var(.., FILTER_VALIDATE_BOOL)`.
pub fn parse_bool(key: &str, v: &str) -> Result<bool> {
    match v.to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Ok(true),
        "0" | "false" | "off" | "no" | "" => Ok(false),
        _ => Err(MessengerError::config(format!(
            "Option \"{key}\" must be a boolean."
        ))),
    }
}

pub fn parse_int(key: &str, v: &str) -> Result<i64> {
    v.trim()
        .parse()
        .map_err(|_| MessengerError::config(format!("Option \"{key}\" must be an integer.")))
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

/// Percent-decoding (`rawurldecode`), plus `+` → space in queries is not applied.
fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| (b as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_redis_and_doctrine_dsns() {
        let d = Dsn::parse("redis://:s%40cret@127.0.0.1:56391/orders/grp/c1?lazy=1&serializer=0")
            .unwrap();
        assert_eq!(d.scheme, "redis");
        assert_eq!(d.user, None);
        assert_eq!(d.password.as_deref(), Some("s@cret"));
        assert_eq!((d.host.as_str(), d.port), ("127.0.0.1", Some(56391)));
        assert_eq!(d.path, ["orders", "grp", "c1"]);
        assert_eq!(d.options["serializer"], "0");

        let d = Dsn::parse("doctrine://default?queue_name=interop_rust").unwrap();
        assert_eq!((d.host.as_str(), d.port), ("default", None));
        assert_eq!(d.options["queue_name"], "interop_rust");
        assert!(d.path.is_empty());

        assert!(Dsn::parse("nonsense").is_err());
    }

    #[test]
    fn bools_like_php() {
        assert!(parse_bool("x", "yes").unwrap());
        assert!(!parse_bool("x", "0").unwrap());
        assert!(parse_bool("x", "maybe").is_err());
    }

    #[test]
    fn percent_decoding_keeps_malformed_sequences() {
        assert_eq!(decode("a%2Fb"), "a/b");
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("%zz"), "%zz");
    }
}
