//! Which native requests must pass Symfony's firewall before their handler
//! runs (security review HIGH 2).
//!
//! In mode A every Rust route is a Symfony route: the firewall and
//! `access_control` run before `RustController`. In mode B a native route
//! never reaches Symfony unless the handler calls PHP, so a route without
//! `#[is_granted]` under an `access_control` path would be public. The
//! server therefore asks the bundle for the `access_control` rules
//! (`AccessMapExporter`: `GET /_oxidize/access-map` over php-fpm, in-process
//! when embedded) and authorizes every native request one of them may cover
//! (the request scope opens before the handler, or the authorization replay
//! runs), exactly like a `#[is_granted]` route. Symfony's 401/403/redirect is
//! relayed as is.
//!
//! The rules are evaluated like Symfony's `AccessMap`: the first matching
//! rule decides; a `PUBLIC_ACCESS` rule leaves the request alone. A rule the
//! server cannot evaluate exactly (host, ips, port, attributes, expressions,
//! a regex the `regex` crate does not accept) counts as matching. Without the
//! rules (an older bundle, PHP unreachable, no service secret over php-fpm)
//! every native request is authorized: fail closed. `OXIDIZE_ACCESS_CONTROL`
//! overrides this (`auto`, the default; `all`; `none`, see [`AccessControl`]).

use crate::fpm::PhpTransport;
use serde_json::Value;

/// Where the bundle's `AccessMapListener` answers (php-fpm, with the service secret).
pub const ACCESS_MAP_PATH: &str = "/_oxidize/access-map";
use std::sync::Arc;
use std::time::{Duration, Instant};

/// `OXIDIZE_ACCESS_CONTROL`: how native routes without `#[is_granted]` learn
/// whether Symfony's firewall must authorize them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AccessControl {
    /// The bundle's `access_control` rules decide (fetched once, kept until a
    /// `clear_cache` / `reboot_kernel` / `restart_engine` control operation);
    /// without them every native request is authorized.
    #[default]
    Auto,
    /// Every native request is authorized by Symfony (one PHP round trip each).
    All,
    /// No request is authorized unless its route has `#[is_granted]`: the
    /// operator asserts that no `access_control` rule covers a native route.
    None,
}

impl AccessControl {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "auto" => Some(Self::Auto),
            "all" => Some(Self::All),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    pub(crate) fn from_env() -> Result<Self, String> {
        match std::env::var("OXIDIZE_ACCESS_CONTROL") {
            Ok(v) if !v.is_empty() => Self::parse(&v).ok_or_else(|| {
                format!("OXIDIZE_ACCESS_CONTROL must be \"auto\", \"all\" or \"none\", got \"{v}\"")
            }),
            _ => Ok(Self::Auto),
        }
    }
}

#[derive(Debug)]
enum PathRule {
    Any,
    Regex(regex::bytes::Regex),
    /// A pattern the `regex` crate refuses: counts as matching.
    Unknown,
}

#[derive(Debug)]
struct Rule {
    path: PathRule,
    methods: Vec<String>,
    uncertain: bool,
    public: bool,
}

/// The `access_control` rules of the Symfony app.
#[derive(Debug, Default)]
pub struct AccessMap {
    rules: Vec<Rule>,
    /// Whether Symfony's `PathRequestMatcher` matches with the `s` flag (dot
    /// matches a newline): Symfony 7.4 added it in a patch release, so the
    /// bundle probes its own matcher and exports the answer (`dotall`).
    dotall: bool,
}

/// PCRE's `$` (no `m`, no `D` flag) also matches before a final "\n"; the
/// `regex` crate's `$` only at the very end. This rewrites every `$` (and
/// `\Z`) outside character classes into `(?:\n?\z)` and keeps `\z` as is, so
/// `^/a$` matches "/a\n" like PCRE while `^/a\z` does not (security review 2
/// LOW 1: trying the path without its final newline for every pattern
/// over-matched `\z`). `None` when the pattern sets the `m` flag inline (then
/// `$` means end of line): the rule counts as matching.
pub(crate) fn pcre_to_rust(pattern: &str) -> Option<String> {
    const DOLLAR: &str = "(?:\\n?\\z)";
    let bytes = pattern.as_bytes();
    let mut out = String::with_capacity(pattern.len() + 8);
    let mut in_class = false;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b'\\' => {
                match bytes.get(i + 1) {
                    Some(b'Z') if !in_class => out.push_str(DOLLAR),
                    Some(_) => {
                        // Copy the escape whole (it may start a multi-byte char).
                        let end = (i + 2..=bytes.len())
                            .find(|&e| pattern.is_char_boundary(e))
                            .unwrap_or(bytes.len());
                        out.push_str(&pattern[i..end]);
                        i = end;
                        continue;
                    }
                    None => out.push('\\'),
                }
                i += 2;
                continue;
            }
            b'[' if !in_class => {
                in_class = true;
                out.push('[');
                i += 1;
                if bytes.get(i) == Some(&b'^') {
                    out.push('^');
                    i += 1;
                }
                // A `]` right after `[` or `[^` is a member of the class.
                if bytes.get(i) == Some(&b']') {
                    out.push(']');
                    i += 1;
                }
                continue;
            }
            b']' if in_class => {
                in_class = false;
                out.push(']');
            }
            b'$' if !in_class => out.push_str(DOLLAR),
            b'(' if !in_class && bytes.get(i + 1) == Some(&b'?') => {
                // An inline flag group: `(?m)`, `(?im:...)`, `(?-m)`.
                let flags = bytes[i + 2..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphabetic() || **b == b'-');
                if flags.clone().any(|b| *b == b'm') {
                    return None;
                }
                out.push('(');
            }
            _ => {
                let end = (i + 1..=bytes.len())
                    .find(|&e| pattern.is_char_boundary(e))
                    .unwrap_or(bytes.len());
                out.push_str(&pattern[i..end]);
                i = end;
                continue;
            }
        }
        i += 1;
    }
    Some(out)
}

/// Builds a rule's path regex like PathRequestMatcher's `preg_match` on bytes.
fn compile_path(pattern: &str, dotall: bool) -> PathRule {
    let Some(translated) = pcre_to_rust(pattern) else {
        return PathRule::Unknown;
    };
    regex::bytes::RegexBuilder::new(&translated)
        .unicode(false)
        .dot_matches_new_line(dotall)
        .build()
        .map_or(PathRule::Unknown, PathRule::Regex)
}

impl AccessMap {
    /// Parses the bundle's export (`{"version": 1, "rules": [..]}`).
    pub fn from_json(v: &Value) -> Result<Self, String> {
        if v["version"].as_u64() != Some(1) {
            return Err(format!("unknown access map version {}", v["version"]));
        }
        let rules = v["rules"].as_array().ok_or("access map without rules")?;
        // PathRequestMatcher: preg_match('{'.$regexp.'}s', ...) on newer
        // Symfony 7.4 releases, without the `s` on older ones (security review
        // 2 HIGH 2); a bundle that does not say: the newer.
        let dotall = v["dotall"].as_bool().unwrap_or(true);
        let rules = rules
            .iter()
            .map(|r| Rule {
                path: match r["path"].as_str() {
                    None => PathRule::Any,
                    Some(p) => compile_path(p, dotall),
                },
                methods: r["methods"]
                    .as_array()
                    .map(|m| {
                        m.iter()
                            .filter_map(|m| m.as_str().map(str::to_ascii_uppercase))
                            .collect()
                    })
                    .unwrap_or_default(),
                uncertain: r["uncertain"].as_bool() != Some(false),
                public: r["public"].as_bool() == Some(true),
            })
            .collect();
        Ok(Self { rules, dotall })
    }

    /// Whether the rules' `.` matches a newline (see [`AccessMap`]).
    pub fn dotall(&self) -> bool {
        self.dotall
    }

    /// No rules: no security, nothing to enforce.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Whether Symfony's firewall must authorize `method` on `path` (the raw
    /// request path; decoded here like Symfony's `rawurldecode`).
    pub fn guarded(&self, method: &str, path: &str) -> bool {
        let decoded = raw_percent_decode(path);
        // A decoded line break is where PCRE and the `regex` crate (and
        // Symfony releases among themselves: the `s` flag) may disagree: such
        // a path always passes the firewall (fail closed).
        if !self.rules.is_empty() && decoded.iter().any(|b| matches!(b, b'\n' | b'\r')) {
            return true;
        }
        for rule in &self.rules {
            if !rule.methods.is_empty()
                && !rule.methods.iter().any(|m| m.eq_ignore_ascii_case(method))
            {
                continue;
            }
            let path_matches = match &rule.path {
                PathRule::Any | PathRule::Unknown => true,
                PathRule::Regex(re) => re.is_match(&decoded),
            };
            if !path_matches {
                continue;
            }
            let exact = !rule.uncertain && !matches!(rule.path, PathRule::Unknown);
            // A rule that may not apply could hand over to a later one: guard.
            return !(exact && rule.public);
        }
        false
    }
}

/// `rawurldecode`: `%XX` decoded, `+` kept.
pub fn raw_percent_decode(s: &str) -> Vec<u8> {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let (Some(h), Some(l)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            ) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// How long a request waits for the rules to be fetched; past it the request
/// is authorized by Symfony (fail closed) and the rules are asked for again a
/// second later (security review 2 MEDIUM 3).
pub const ACCESS_MAP_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the startup handshake waits for the rules (the embedded engine
/// may still be booting the kernel and warming its cache).
pub const STARTUP_ACCESS_MAP_TIMEOUT: Duration = Duration::from_secs(120);

/// The rules, fetched lazily and kept; refetched after a failure (at most
/// once a second) and after control operations that may change them.
///
/// One fetch at a time, never under the cache's lock: while it runs, every
/// other request is authorized by Symfony instead of waiting (security review
/// 2 MEDIUM 3: a tokio mutex held across a FastCGI request without a timeout
/// made every native request wait for it, and with php-fpm saturated the
/// whole native surface hung). A fetch gives up after [`ACCESS_MAP_TIMEOUT`].
#[derive(Debug)]
pub struct AccessRules {
    state: std::sync::Mutex<Cached>,
    fetching: tokio::sync::Mutex<()>,
    timeout: Duration,
}

impl Default for AccessRules {
    fn default() -> Self {
        Self::with_timeout(ACCESS_MAP_TIMEOUT)
    }
}

#[derive(Debug, Default)]
struct Cached {
    map: Option<Arc<AccessMap>>,
    failed_at: Option<Instant>,
    failures: u64,
    /// Why the last fetch failed (readiness, the startup handshake).
    last_error: Option<String>,
    /// Bumped by [`AccessRules::forget`]: a fetch that started before does
    /// not store its (possibly stale) rules.
    generation: u64,
}

/// What the cache says without fetching.
enum Cache {
    Loaded(Arc<AccessMap>),
    /// A fetch failed less than a second ago.
    Failing,
    Empty(u64),
}

impl AccessRules {
    /// Rules fetched with this per-fetch timeout.
    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            state: std::sync::Mutex::default(),
            fetching: tokio::sync::Mutex::new(()),
            timeout,
        }
    }

    fn cached(&self) -> std::sync::MutexGuard<'_, Cached> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn peek(&self) -> Cache {
        let cached = self.cached();
        match &cached.map {
            Some(map) => Cache::Loaded(map.clone()),
            None if cached
                .failed_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1)) =>
            {
                Cache::Failing
            }
            None => Cache::Empty(cached.generation),
        }
    }

    /// The rules, or `None` when they cannot be had right now (then guard
    /// everything): fetched by at most one request at a time, the others do
    /// not wait for it.
    pub async fn get(
        &self,
        php: &dyn PhpTransport,
        secret: Option<&str>,
    ) -> Option<Arc<AccessMap>> {
        if let Cache::Loaded(map) = self.peek() {
            return Some(map);
        }
        let Ok(_fetching) = self.fetching.try_lock() else {
            return None; // another request is fetching them
        };
        self.fetch(php, secret, self.timeout).await
    }

    /// The startup handshake: waits for a running fetch and gives the bundle
    /// up to `timeout` to answer.
    pub async fn load(
        &self,
        php: &dyn PhpTransport,
        secret: Option<&str>,
        timeout: Duration,
    ) -> Option<Arc<AccessMap>> {
        let _fetching = self.fetching.lock().await;
        self.fetch(php, secret, timeout).await
    }

    /// Fetches the rules unless they are cached or failed a moment ago (the
    /// caller holds `fetching`).
    async fn fetch(
        &self,
        php: &dyn PhpTransport,
        secret: Option<&str>,
        timeout: Duration,
    ) -> Option<Arc<AccessMap>> {
        let generation = match self.peek() {
            Cache::Loaded(map) => return Some(map),
            Cache::Failing => return None,
            Cache::Empty(generation) => generation,
        };
        let fetched = match tokio::time::timeout(timeout, php.access_map(secret)).await {
            Ok(answer) => answer.and_then(|v| AccessMap::from_json(&v)),
            Err(_) => Err(format!("no answer within {} ms", timeout.as_millis())),
        };
        let mut cached = self.cached();
        if cached.generation != generation {
            return None; // forgotten meanwhile: the next request fetches again
        }
        match fetched {
            Ok(map) => {
                tracing::info!(
                    "access_control rules loaded: {} rules (dotall: {})",
                    map.rules.len(),
                    map.dotall
                );
                let map = Arc::new(map);
                cached.map = Some(map.clone());
                cached.failed_at = None;
                cached.last_error = None;
                Some(map)
            }
            Err(e) => {
                crate::metrics::METRICS.access_map_failures.inc();
                if cached.failures.is_multiple_of(100) {
                    tracing::warn!(
                        "cannot read the access_control rules ({e}); every native request is authorized by Symfony ({} so far)",
                        cached.failures + 1
                    );
                }
                cached.failures += 1;
                cached.failed_at = Some(Instant::now());
                cached.last_error = Some(e);
                None
            }
        }
    }

    /// Whether the rules are loaded, and why the last fetch failed; without
    /// waiting (always `Some`; kept an `Option` for callers).
    pub fn status(&self) -> Option<(bool, Option<String>)> {
        let cached = self.cached();
        Some((cached.map.is_some(), cached.last_error.clone()))
    }

    /// Forgets the rules (after `clear_cache`, `reboot_kernel`, `restart_engine`).
    pub async fn forget(&self) {
        let mut cached = self.cached();
        cached.map = None;
        cached.failed_at = None;
        cached.generation += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(rules: Value) -> AccessMap {
        AccessMap::from_json(&json!({ "version": 1, "rules": rules })).unwrap()
    }

    #[test]
    fn the_first_matching_rule_decides() {
        let m = map(json!([
            { "path": "^/rust/reports/public", "methods": [], "uncertain": false, "public": true },
            { "path": "^/rust/reports", "methods": [], "uncertain": false, "public": false },
            { "path": "^/rust/post", "methods": ["POST"], "uncertain": false, "public": false },
            { "path": "^/", "methods": [], "uncertain": false, "public": true },
        ]));
        assert!(m.guarded("GET", "/rust/reports/x"));
        assert!(!m.guarded("GET", "/rust/reports/public/x"));
        assert!(m.guarded("POST", "/rust/post"));
        assert!(
            !m.guarded("GET", "/rust/post"),
            "another method: the public catch-all"
        );
        assert!(!m.guarded("GET", "/rust/hello"));
        assert!(
            m.guarded("GET", "/rust/%72eports/x"),
            "decoded like rawurldecode"
        );
        assert!(m.guarded("GET", "/rust/reports%0A"));
    }

    #[test]
    fn what_cannot_be_evaluated_guards() {
        let m = map(json!([
            { "path": "^/internal", "methods": [], "uncertain": true, "public": true },
            { "path": "(?<=x)/look", "methods": [], "uncertain": false, "public": true },
        ]));
        assert!(
            m.guarded("GET", "/internal/x"),
            "an ips/host rule may not apply: a later rule could"
        );
        assert!(
            m.guarded("GET", "/anything"),
            "an unsupported regex counts as matching"
        );
        assert!(
            !map(json!([])).guarded("GET", "/x"),
            "no rules: nothing to enforce"
        );
        assert!(
            map(json!([{ "path": null, "methods": [] }])).guarded("GET", "/x"),
            "fields missing: uncertain, not public"
        );
        assert!(AccessMap::from_json(&json!({ "version": 2, "rules": [] })).is_err());
    }

    #[test]
    fn pcre_dollar_also_matches_before_a_final_newline() {
        let m = map(
            json!([{ "path": "^/admin$", "methods": [], "uncertain": false, "public": false }]),
        );
        assert!(m.guarded("GET", "/admin"));
        assert!(m.guarded("GET", "/admin%0A"));
        assert!(!m.guarded("GET", "/admin/x"));
    }

    fn matches(pattern: &str, dotall: bool, path: &[u8]) -> bool {
        match compile_path(pattern, dotall) {
            PathRule::Regex(re) => re.is_match(path),
            PathRule::Any | PathRule::Unknown => true,
        }
    }

    // Security review 2 HIGH 2: Symfony 7.4.8's PathRequestMatcher has no `s`
    // flag (7.4.25 has). PUBLIC `^/area/public/.+$` then `^/area` ROLE_ADMIN:
    // GET /area/public/a%0Ab was unguarded in Rust (dot matched the newline)
    // while Symfony 7.4.8 applied ROLE_ADMIN. Now the bundle exports `dotall`
    // and any decoded line break passes the firewall.
    #[test]
    fn a_decoded_line_break_always_passes_the_firewall() {
        for dotall in [false, true] {
            let m = AccessMap::from_json(&json!({ "version": 1, "dotall": dotall, "rules": [
                { "path": "^/area/public/.+$", "methods": [], "uncertain": false, "public": true },
                { "path": "^/area", "methods": [], "uncertain": false, "public": false },
            ]}))
            .unwrap();
            assert_eq!(m.dotall(), dotall);
            assert!(m.guarded("GET", "/area/public/a%0Ab"), "dotall {dotall}");
            assert!(m.guarded("GET", "/area/public/a%0Db"), "dotall {dotall}");
            assert!(m.guarded("GET", "/elsewhere%0A"), "dotall {dotall}");
            assert!(!m.guarded("GET", "/area/public/ab"), "dotall {dotall}");
        }
        // No rules (no security): nothing to enforce, line break or not.
        assert!(!map(json!([])).guarded("GET", "/a%0Ab"));
        // A bundle that does not export it: the newer Symfony's `s` flag.
        assert!(map(json!([])).dotall());
    }

    #[test]
    fn the_dot_follows_the_exported_dialect() {
        assert!(matches("^/a.b$", true, b"/a\nb"));
        assert!(!matches("^/a.b$", false, b"/a\nb"));
        assert!(matches("^/a.b$", false, b"/a-b"));
    }

    // Security review 2 LOW 1: the path was also tried without a final "\n"
    // for every pattern, so PUBLIC `^/pub/[a-z]+\z` matched "/pub/abc\n"
    // (PCRE does not). Now only `$` (and `\Z`) match before a final newline.
    #[test]
    fn only_dollar_matches_before_a_final_newline() {
        assert!(matches("^/admin$", true, b"/admin\n"));
        assert!(matches("^/admin\\Z", true, b"/admin\n"));
        assert!(!matches("^/pub/[a-z]+\\z", true, b"/pub/abc\n"));
        assert!(matches("^/pub/[a-z]+\\z", true, b"/pub/abc"));
        assert!(!matches("^/admin$", true, b"/admin\nx"));
        assert!(!matches("^/admin$", true, b"/admin\n\n"));
        // `$` inside a class and escaped stays a literal dollar.
        assert!(matches("^/[$]x$", true, b"/$x"));
        assert!(matches("^/\\$x$", true, b"/$x"));
        assert!(matches("^/[]$]x", true, b"/]x"));
        assert!(matches("^/[^]$]x", true, b"/ax"));
        assert!(!matches("^/[^]$]x", true, b"/$x"));
        // `(?m)`: `$` is the end of a line, not translated: uncertain.
        assert!(pcre_to_rust("(?m)^/a$").is_none());
        assert!(pcre_to_rust("^/(?im:a)$").is_none());
        assert_eq!(
            pcre_to_rust("^/(?i:a)$").as_deref(),
            Some("^/(?i:a)(?:\\n?\\z)")
        );
        assert_eq!(pcre_to_rust("^/é$").as_deref(), Some("^/é(?:\\n?\\z)"));
    }

    #[test]
    fn raw_decoding_keeps_plus_and_bad_escapes() {
        assert_eq!(raw_percent_decode("/a+b%2Fc%zz%4"), b"/a+b/c%zz%4");
    }
}
