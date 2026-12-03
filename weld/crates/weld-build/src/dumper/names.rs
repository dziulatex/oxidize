//! Getter names for services.

use crate::definition::{ContainerDefinition, Definition};
use std::collections::{BTreeMap, BTreeSet};

/// `snake_case` of the type name; colliding names use the whole module path.
pub fn getter_names(c: &ContainerDefinition) -> BTreeMap<&str, String> {
    let short = |d: &Definition| snake(d.class.rsplit("::").next().unwrap_or(&d.class));
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for d in c.definitions.values() {
        *counts.entry(short(d)).or_default() += 1;
    }
    let mut taken = BTreeSet::new();
    c.definitions
        .values()
        .map(|d| {
            let s = short(d);
            let mut name = if counts[&s] == 1 {
                s
            } else {
                d.class
                    .trim_start_matches("crate::")
                    .split("::")
                    .map(snake)
                    .collect::<Vec<_>>()
                    .join("_")
            };
            if is_reserved(&name) {
                name.push_str("_service");
            }
            while !taken.insert(name.clone()) {
                name.push('_');
            }
            (d.id.as_str(), name)
        })
        .collect()
}

fn is_reserved(name: &str) -> bool {
    matches!(
        name,
        "new"
            | "get"
            | "has"
            | "parameter"
            | "default"
            | "self"
            | "type"
            | "move"
            | "ref"
            | "box"
            | "fn"
            | "mod"
            | "use"
            | "impl"
            | "trait"
            | "struct"
            | "enum"
            | "match"
            | "loop"
            | "dyn"
            | "async"
            | "await"
            | "crate"
            | "super"
            | "weak"
            | "inner"
            | "clone"
            | "deref"
    ) || name.starts_with("build_")
        || name.starts_with("s_")
        || name.starts_with("set_")
}

/// `HTTPClientFactory` → `http_client_factory`.
pub fn snake(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (i, &ch) in chars.iter().enumerate() {
        if ch.is_uppercase() {
            let prev_lower =
                i > 0 && (chars[i - 1].is_lowercase() || chars[i - 1].is_ascii_digit());
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            let prev_upper = i > 0 && chars[i - 1].is_uppercase();
            if i > 0 && (prev_lower || (prev_upper && next_lower)) && !out.ends_with('_') {
                out.push('_');
            }
            out.extend(ch.to_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}
