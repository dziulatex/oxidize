//! Client-controlled request paths and queries: the `/_oxidize` refusal,
//! percent-decoding, and `access_control` rule evaluation (access.rs).
//!
//! Oracles: no panic; decisions depend only on the decoded path (Symfony
//! decides on `rawurldecode`d bytes, so a path and the fully percent-encoded
//! form of its decoding must get the same answer); decoding is the identity
//! on text without escapes.
#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use oxidize_server::access::{raw_percent_decode, AccessMap};
use oxidize_server::{internal_path, percent_decode};
use serde_json::json;

const PATTERNS: &[&str] = &[
    "^/admin",
    "^/admin$",
    "^/rust/reports/public",
    "^/rust/(reports|post)",
    "^/_oxidize",
    "/api/.+/edit$",
    "^/[a-z]+/\\d+$",
    "(?i)^/SECRET",
    "^/",
    "(?<=x)/look",
    "^/caf\\xc3\\xa9",
];
const METHODS: &[&str] = &[
    "GET", "POST", "PUT", "DELETE", "HEAD", "PATCH", "PURGE", "get",
];

#[derive(Arbitrary, Debug)]
struct RuleIn {
    pattern: Option<u8>,
    custom: Option<String>,
    methods: Vec<u8>,
    uncertain: bool,
    public: bool,
}

#[derive(Arbitrary, Debug)]
struct Input {
    method: u8,
    raw_method: Option<String>,
    path: String,
    rules: Vec<RuleIn>,
}

fn encode_all(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("%{b:02X}")).collect()
}

fuzz_target!(|input: Input| {
    let path = &input.path;
    let decoded = raw_percent_decode(path);
    let encoded = encode_all(&decoded);
    assert_eq!(
        raw_percent_decode(&encoded),
        decoded,
        "decode . encode = id"
    );

    // The /_oxidize refusal sees through any encoding of the same bytes.
    assert_eq!(internal_path(path), internal_path(&encoded), "{path:?}");
    if !path.contains('%') {
        assert_eq!(decoded, path.as_bytes());
    }
    if !path.contains('%') && !path.contains('+') {
        assert_eq!(percent_decode(path), *path);
    }

    let rules: Vec<_> = input
        .rules
        .iter()
        .take(8)
        .map(|r| {
            let path = match (&r.custom, r.pattern) {
                (Some(c), _) if c.len() <= 24 => json!(c),
                (_, Some(p)) => json!(PATTERNS[p as usize % PATTERNS.len()]),
                _ => json!(null),
            };
            let methods: Vec<&str> = r
                .methods
                .iter()
                .take(4)
                .map(|m| METHODS[*m as usize % METHODS.len()])
                .collect();
            json!({ "path": path, "methods": methods, "uncertain": r.uncertain, "public": r.public })
        })
        .collect();
    let Ok(map) = AccessMap::from_json(&json!({ "version": 1, "rules": rules })) else {
        return;
    };
    let method = input
        .raw_method
        .as_deref()
        .unwrap_or(METHODS[input.method as usize % METHODS.len()]);
    let guarded = map.guarded(method, path);
    assert_eq!(guarded, map.guarded(method, &encoded), "{path:?}");
    // A method is matched case-insensitively, like Symfony's (uppercased) method.
    assert_eq!(guarded, map.guarded(&method.to_ascii_lowercase(), path));
});
