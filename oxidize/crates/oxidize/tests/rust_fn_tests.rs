//! `#[rust_fn]` registration and calls, without PHP.

use oxidize::functions::{call_function, duplicate_functions, functions, Twig};
use oxidize::prelude::*;
use oxidize::NoServices;
use serde_json::json;

#[rust_fn(twig = "filter")]
fn slugify(text: String) -> String {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

#[rust_fn(name = "money", twig = "function")]
fn format_money(cents: i64, currency: Option<String>) -> String {
    format!(
        "{}.{:02} {}",
        cents / 100,
        cents % 100,
        currency.unwrap_or_else(|| "PLN".into())
    )
}

#[rust_fn]
#[fallible]
fn parse_int(s: String) -> Result<i64, String> {
    s.trim().parse().map_err(|_| format!("not an integer: {s}"))
}

#[rust_fn]
fn needs_ctx(ctx: &Ctx, name: String) -> bool {
    ctx.service(&name).is_ok()
}

#[test]
fn functions_are_listed_with_twig_kind() {
    let got: Vec<_> = functions().iter().map(|f| (f.name, f.twig)).collect();
    assert_eq!(
        got,
        [
            ("money", Twig::Function),
            ("needs_ctx", Twig::None),
            ("parse_int", Twig::None),
            ("slugify", Twig::Filter)
        ]
    );
    assert!(duplicate_functions().is_empty());
}

#[test]
fn calls_decode_arguments_and_optional_ones() {
    assert_eq!(
        call_function("slugify", vec![json!("Hello, Rust World!")], &NoServices),
        Ok(json!("hello-rust-world"))
    );
    assert_eq!(
        call_function("money", vec![json!(12345)], &NoServices),
        Ok(json!("123.45 PLN"))
    );
    assert_eq!(
        call_function("money", vec![json!(5), json!("EUR")], &NoServices),
        Ok(json!("0.05 EUR"))
    );
    assert_eq!(
        call_function("needs_ctx", vec![json!("x")], &NoServices),
        Ok(json!(false))
    );
}

#[test]
fn errors_unknown_and_bad_arguments() {
    assert_eq!(
        call_function("parse_int", vec![json!("x")], &NoServices),
        Err("not an integer: x".into())
    );
    assert_eq!(
        call_function("parse_int", vec![json!(" 7 ")], &NoServices),
        Ok(json!(7))
    );
    assert_eq!(
        call_function("nope", vec![], &NoServices),
        Err("No Rust function named \"nope\"".into())
    );
    assert!(call_function("slugify", vec![json!(1)], &NoServices)
        .unwrap_err()
        .starts_with("argument $text:"));
}
