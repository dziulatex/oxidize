//! Environment variable processors, resolved at the first access of the service
//! that needs them (Symfony resolves `%env()%` lazily the same way).
//!
//! The build script validates the processor chain and generates calls such as
//! `weld::env::var("PORT").or_default("8080").int()`.
//!
//! Failures panic with Symfony's messages, since a misconfigured environment is
//! not recoverable by the service that asked for it.
//!
//! Processors that transform the value (`default`, `base64`, `file`, `trim`,
//! `resolve`) return an [`EnvVar`]; casts (`string`, `int`, `float`, `bool`, `json`,
//! `csv`, `url`, `query_string`, `enum`) end the chain.

pub mod codecs;

pub use codecs::Url;

/// An environment variable on its way through the processor chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvVar {
    name: &'static str,
    value: Option<String>,
}

/// Reads the variable `name` from the process environment.
pub fn var(name: &'static str) -> EnvVar {
    EnvVar::from_value(name, std::env::var(name).ok())
}

impl EnvVar {
    /// Builds a value without touching the process environment (used by tests).
    pub fn from_value(name: &'static str, value: Option<String>) -> Self {
        EnvVar { name, value }
    }

    /// `default:` processor: an unset *or empty* variable falls back to `fallback`.
    pub fn or_default(mut self, fallback: &'static str) -> Self {
        if self.value.as_deref().is_none_or(str::is_empty) {
            self.value = Some(fallback.to_owned());
        }
        self
    }

    /// The raw value, panicking when the variable is not set.
    pub fn raw(self) -> String {
        match self.value {
            Some(v) => v,
            None => panic!("Environment variable not found: \"{}\".", self.name),
        }
    }

    /// `string:` processor (also the default when no cast is given).
    pub fn string<T: From<String>>(self) -> T {
        T::from(self.raw())
    }

    /// `int:` processor. Accepts integers and floats (truncated, like PHP's cast).
    pub fn int<T: TryFrom<i64>>(self) -> T {
        let name = self.name;
        let raw = self.raw();
        let n = parse_int(&raw)
            .unwrap_or_else(|| panic!("Non-numeric env var \"{name}\" cannot be cast to int."));
        T::try_from(n).unwrap_or_else(|_| {
            panic!("Env var \"{name}\" value {n} does not fit the target integer type.")
        })
    }

    /// `bool:` processor, following PHP's `FILTER_VALIDATE_BOOL` then numeric rules:
    /// `1`, `true`, `on`, `yes` (any case) and non-zero numbers are true.
    pub fn bool(self) -> bool {
        parse_bool(&self.raw())
    }

    /// `float:` processor.
    pub fn float<T: FromEnvFloat>(self) -> T {
        let name = self.name;
        let raw = self.raw();
        let f = raw
            .trim()
            .parse::<f64>()
            .unwrap_or_else(|_| panic!("Non-numeric env var \"{name}\" cannot be cast to float."));
        T::from_f64(f)
    }

    /// `json:` processor: decodes into any `serde` type (`serde_json::Value` included).
    pub fn json<T: serde::de::DeserializeOwned>(self) -> T {
        let name = self.name;
        let raw = self.raw();
        serde_json::from_str(&raw)
            .unwrap_or_else(|e| panic!("Invalid JSON in env var \"{name}\": {e}"))
    }

    /// `csv:` processor: one CSV line (comma separator, `"` quotes).
    pub fn csv<T: FromIterator<String>>(self) -> T {
        let name = self.name;
        let raw = self.raw();
        codecs::parse_csv(&raw)
            .unwrap_or_else(|e| panic!("Invalid CSV in env var \"{name}\": {e}"))
            .into_iter()
            .collect()
    }

    /// `url:` processor: the URL's components (PHP's `parse_url`).
    pub fn url<T: From<Url>>(self) -> T {
        let name = self.name;
        let raw = self.raw();
        T::from(
            Url::parse(&raw)
                .unwrap_or_else(|| panic!("Invalid URL in env var \"{name}\": \"{raw}\".")),
        )
    }

    /// `query_string:` processor: `a=1&b=x%20y` → pairs (PHP's `parse_str`, flat keys).
    pub fn query_string<T: FromIterator<(String, String)>>(self) -> T {
        codecs::parse_query(&self.raw()).into_iter().collect()
    }

    /// `enum:` processor: the value parsed with `FromStr` (Symfony: `BackedEnum::from`).
    pub fn parse_enum<T: std::str::FromStr>(self) -> T
    where
        T::Err: std::fmt::Display,
    {
        let name = self.name;
        let raw = self.raw();
        raw.parse::<T>().unwrap_or_else(|e| {
            panic!(
                "Env var \"{name}\" has value \"{raw}\", which is not a valid {}: {e}",
                std::any::type_name::<T>()
            )
        })
    }

    /// `trim:` processor.
    pub fn trim(mut self) -> Self {
        self.value = self.value.map(|v| v.trim().to_owned());
        self
    }

    /// `base64:` processor (standard or URL-safe alphabet, padding optional).
    pub fn base64(mut self) -> Self {
        let name = self.name;
        let raw = self.raw_ref();
        let bytes = codecs::base64_decode(raw)
            .unwrap_or_else(|| panic!("Invalid base64 in env var \"{name}\"."));
        let text = String::from_utf8(bytes).unwrap_or_else(|_| {
            panic!("Env var \"{name}\" decodes from base64 to bytes that are not UTF-8.")
        });
        self.value = Some(text);
        self
    }

    /// `file:` processor: the contents of the file whose path is the value.
    pub fn file(mut self) -> Self {
        let name = self.name;
        let path = self.raw_ref().to_owned();
        let contents = std::fs::read_to_string(&path)
            .unwrap_or_else(|_| panic!("File \"{path}\" not found (resolved from \"{name}\")."));
        self.value = Some(contents);
        self
    }

    /// `resolve:` processor: replaces `%param%` with parameter values; `%%` is `%`.
    pub fn resolve(mut self, params: &[(&str, &str)]) -> Self {
        let name = self.name;
        let raw = self.raw_ref();
        let resolved = codecs::resolve_params(raw, params).unwrap_or_else(|p| {
            panic!("Env var \"{name}\" references a non-existent parameter \"{p}\".")
        });
        self.value = Some(resolved);
        self
    }

    fn raw_ref(&self) -> &str {
        match &self.value {
            Some(v) => v,
            None => panic!("Environment variable not found: \"{}\".", self.name),
        }
    }
}

/// Targets of the `float:` processor.
pub trait FromEnvFloat {
    fn from_f64(f: f64) -> Self;
}

impl FromEnvFloat for f64 {
    fn from_f64(f: f64) -> Self {
        f
    }
}

impl FromEnvFloat for f32 {
    fn from_f64(f: f64) -> Self {
        f as f32
    }
}

/// Integer parsing used by the `int:` processor.
pub fn parse_int(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if let Ok(n) = s.parse::<i64>() {
        return Some(n);
    }
    let f = s.parse::<f64>().ok()?;
    if f.is_finite() && f >= i64::MIN as f64 && f < i64::MAX as f64 {
        Some(f.trunc() as i64)
    } else {
        None
    }
}

/// Boolean parsing used by the `bool:` processor.
pub fn parse_bool(raw: &str) -> bool {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "1" | "true" | "on" | "yes" => true,
        _ => s.parse::<f64>().is_ok_and(|f| f != 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn v(value: Option<&str>) -> EnvVar {
        EnvVar::from_value("X", value.map(str::to_owned))
    }

    #[test]
    fn default_applies_to_unset_and_empty_only() {
        assert_eq!(v(None).or_default("d").raw(), "d");
        assert_eq!(v(Some("")).or_default("d").raw(), "d");
        assert_eq!(v(Some("set")).or_default("d").raw(), "set");
    }

    #[test]
    #[should_panic(expected = "Environment variable not found: \"X\".")]
    fn missing_variable_panics_with_symfony_message() {
        v(None).raw();
    }

    #[test]
    fn int_accepts_floats_by_truncation() {
        assert_eq!(v(Some(" 42 ")).int::<i64>(), 42);
        assert_eq!(v(Some("3.9")).int::<i32>(), 3);
        assert_eq!(v(Some("-3.9")).int::<i32>(), -3);
    }

    #[test]
    #[should_panic(expected = "Non-numeric env var \"X\" cannot be cast to int.")]
    fn int_rejects_text() {
        v(Some("eighty")).int::<i64>();
    }

    #[test]
    #[should_panic(expected = "does not fit the target integer type")]
    fn int_rejects_out_of_range() {
        v(Some("70000")).int::<u16>();
    }

    #[test]
    fn bool_rules() {
        for t in ["1", "true", "TRUE", "on", "yes", "2", "0.5", "-1"] {
            assert!(parse_bool(t), "{t}");
        }
        for f in ["0", "false", "off", "no", "", "maybe", "0.0"] {
            assert!(!parse_bool(f), "{f}");
        }
    }

    #[test]
    fn string_converts_into_target() {
        let s: std::sync::Arc<str> = v(Some("hi")).string::<String>().into();
        assert_eq!(&*s, "hi");
    }

    proptest! {
        #[test]
        fn int_roundtrips_every_i64(n in any::<i64>()) {
            prop_assert_eq!(parse_int(&n.to_string()), Some(n));
        }

        #[test]
        fn bool_of_integer_is_nonzero(n in any::<i64>()) {
            prop_assert_eq!(parse_bool(&n.to_string()), n != 0);
        }

        #[test]
        fn default_is_identity_on_nonempty(s in ".+", d in ".*") {
            prop_assert_eq!(v(Some(&s)).or_default(Box::leak(d.into_boxed_str())).raw(), s);
        }
    }
}

#[cfg(test)]
mod processor_tests;
