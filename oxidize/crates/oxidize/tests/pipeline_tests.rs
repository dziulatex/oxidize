//! Path matching and fast-route selection.

use oxidize::pipeline::{match_fast, match_path};
use oxidize::prelude::*;

#[route("/f/items/{id}", methods = ["GET"], fast)]
fn fast_item(id: u32) -> String {
    format!("item {id}")
}

#[route("/f/items/special", methods = ["GET"], fast)]
fn fast_special() -> &'static str {
    "special"
}

#[route("/f/slow/{id}")]
fn not_fast(id: u32) -> String {
    id.to_string()
}

#[test]
fn path_matching() {
    assert_eq!(match_path("/a/{x}/c", "/a/b/c").unwrap()["x"], "b");
    assert_eq!(match_path("/a/{x}", "/a/caf%C3%A9").unwrap()["x"], "café");
    assert!(match_path("/a/{x}", "/a/").is_none());
    assert!(match_path("/a/{x}", "/a/b/c").is_none());
    assert!(match_path("/a/b", "/a/c").is_none());
    assert!(match_path("/", "/").is_some());
    assert_eq!(
        match_path("/a/{x}", "/a/100%").unwrap()["x"],
        "100%",
        "bad escapes stay literal"
    );
}

#[test]
fn only_fast_routes_most_specific_first_and_methods() {
    assert_eq!(match_fast("GET", "/f/items/7").unwrap().0.name, "fast_item");
    assert_eq!(
        match_fast("GET", "/f/items/special").unwrap().0.name,
        "fast_special",
        "literal beats placeholder"
    );
    assert_eq!(
        match_fast("HEAD", "/f/items/7").unwrap().0.name,
        "fast_item",
        "HEAD allowed for GET routes"
    );
    assert!(
        match_fast("POST", "/f/items/7").is_none(),
        "method not allowed: falls back to Symfony"
    );
    assert!(
        match_fast("GET", "/f/slow/1").is_none(),
        "routes without `fast` never match"
    );
}
