//! The processor chain on `EnvVar` (no process environment involved).

use super::*;
use std::collections::BTreeMap;

fn v(value: &str) -> EnvVar {
    EnvVar::from_value("X", Some(value.to_owned()))
}

#[derive(Debug, PartialEq)]
enum Level {
    Low,
    High,
}

impl std::str::FromStr for Level {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "low" => Ok(Level::Low),
            "high" => Ok(Level::High),
            _ => Err("expected low or high".into()),
        }
    }
}

#[test]
fn casts() {
    assert_eq!(v(" 2.5 ").float::<f64>(), 2.5);
    assert_eq!(v("1").float::<f32>(), 1.0);
    let json: BTreeMap<String, Vec<u8>> = v(r#"{"a":[1,2]}"#).json();
    assert_eq!(json["a"], [1, 2]);
    assert_eq!(v("a,\"b,c\"").csv::<Vec<String>>(), ["a", "b,c"]);
    assert_eq!(v("mysql://u@h:1/db").url::<Url>().port, Some(1));
    let q: BTreeMap<String, String> = v("a=1&b=2").query_string();
    assert_eq!(q["b"], "2");
    assert_eq!(v("high").parse_enum::<Level>(), Level::High);
    assert_eq!(v("low").parse_enum::<Level>(), Level::Low);
}

#[test]
fn transforms_chain() {
    assert_eq!(v("  x  ").trim().raw(), "x");
    assert_eq!(v("IDQyIA==").base64().trim().int::<i32>(), 42);
    let file = std::env::temp_dir().join(format!("weld-env-{}.txt", std::process::id()));
    std::fs::write(&file, "secret\n").unwrap();
    assert_eq!(v(file.to_str().unwrap()).file().trim().raw(), "secret");
    std::fs::remove_file(&file).unwrap();
    assert_eq!(
        v("%dir%/app.log").resolve(&[("dir", "/var/log")]).raw(),
        "/var/log/app.log"
    );
    assert_eq!(
        EnvVar::from_value("X", None)
            .or_default("YQ==")
            .base64()
            .raw(),
        "a"
    );
}

#[test]
#[should_panic(expected = "Non-numeric env var \"X\" cannot be cast to float.")]
fn float_rejects_text() {
    v("abc").float::<f64>();
}

#[test]
#[should_panic(expected = "Invalid JSON in env var \"X\"")]
fn json_rejects_garbage() {
    let _: serde_json::Value = v("{").json();
}

#[test]
#[should_panic(expected = "is not a valid")]
fn enum_rejects_unknown_case() {
    v("medium").parse_enum::<Level>();
}

#[test]
#[should_panic(expected = "File \"/definitely/missing\" not found (resolved from \"X\").")]
fn file_must_exist() {
    v("/definitely/missing").file();
}

#[test]
#[should_panic(expected = "references a non-existent parameter \"nope\"")]
fn resolve_unknown_parameter() {
    v("%nope%").resolve(&[]);
}

#[test]
#[should_panic(expected = "Invalid base64 in env var \"X\".")]
fn base64_rejects_garbage() {
    v("***").base64();
}
