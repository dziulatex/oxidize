//! Trait ids that carry generic arguments.
//!
//! A trait is identified by its canonical path plus its canonical type arguments, as
//! Rust text: `crate::Handler<crate::shop::Order>`. Two instantiations of one generic
//! trait are therefore two traits for autowiring, aliases, decorators and iterators.
//! A non-generic trait id is just its path, so nothing changes for it.
//!
//! An impl that is generic over a type parameter used directly as a trait argument
//! (`impl<E> Listener<E> for Audit`) is recorded with [`WILDCARD`] in that position
//! (`crate::Listener<_>`) and matches every instantiation (rustc checks the bounds in
//! the generated container).

/// Placeholder for an impl type parameter in a trait argument position.
pub const WILDCARD: &str = "_";

/// Tag attribute that `#[autoconfigure_tag]` on a generic trait adds to each tag: the
/// type arguments of the implemented instantiation, public ids joined by `", "`.
pub const TYPE_ARGS_ATTR: &str = "type_args";

/// `crate::H<A, B<C>>` → (`crate::H`, [`A`, `B<C>`]); a path without `<..>` has no
/// arguments. `Fn(A) -> R` style traits keep their parenthesised part in the base.
pub fn split(path: &str) -> (&str, Vec<&str>) {
    let Some(open) = path.find('<') else {
        return (path, Vec::new());
    };
    if path[..open].contains('(') || !path.ends_with('>') {
        return (path, Vec::new());
    }
    let base = &path[..open];
    let inner = &path[open + 1..path.len() - 1];
    let mut args = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let bytes = inner.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'<' | b'(' | b'[' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'-' => {}
            b'>' | b')' | b']' => depth -= 1,
            b',' if depth == 0 => {
                args.push(inner[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    let last = inner[start..].trim();
    if !last.is_empty() || !args.is_empty() {
        args.push(last);
    }
    (base, args)
}

/// The trait path without its generic arguments.
pub fn base(path: &str) -> &str {
    split(path).0
}

/// Whether `path` names a trait instantiated with generic arguments.
pub fn is_generic(path: &str) -> bool {
    !split(path).1.is_empty()
}

/// Whether `path` comes from a generic impl (an argument is [`WILDCARD`]).
pub fn is_pattern(path: &str) -> bool {
    split(path).1.contains(&WILDCARD)
}

/// Whether an impl of `implemented` (possibly a pattern) provides trait `wanted`.
pub fn matches(implemented: &str, wanted: &str) -> bool {
    if implemented == wanted {
        return true;
    }
    let (base_i, args_i) = split(implemented);
    let (base_w, args_w) = split(wanted);
    base_i == base_w
        && !args_i.is_empty()
        && args_i.len() == args_w.len()
        && args_i
            .iter()
            .zip(&args_w)
            .all(|(i, w)| *i == WILDCARD || i == w)
}

/// Replaces the impl type parameters `params` that appear as whole trait arguments of
/// `path` with [`WILDCARD`]: `crate::Listener<E>` with `[E]` → `crate::Listener<_>`.
pub fn wildcard_params(path: &str, params: &[String]) -> String {
    let (base, args) = split(path);
    if args.is_empty() || !args.iter().any(|a| params.iter().any(|p| p == a)) {
        return path.to_owned();
    }
    let args: Vec<&str> = args
        .into_iter()
        .map(|a| {
            if params.iter().any(|p| p == a) {
                WILDCARD
            } else {
                a
            }
        })
        .collect();
    format!("{base}<{}>", args.join(", "))
}

/// A named alias id `Trait name` → (`Trait`, `name`); `None` for a default alias. The
/// separator is the first space outside generic arguments (`H<A, B> fast`).
pub fn split_alias(alias: &str) -> Option<(&str, &str)> {
    let mut depth = 0i32;
    let bytes = alias.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'<' | b'(' | b'[' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'-' => {}
            b'>' | b')' | b']' => depth -= 1,
            b' ' if depth == 0 => return Some((&alias[..i], &alias[i + 1..])),
            _ => {}
        }
    }
    None
}

/// Applies `f` to every path-like token of a type text (`crate::a::B`, `String`,
/// `dyn`), keeping punctuation and spacing: used to turn every `crate::` path inside
/// generic arguments into a public id or a path for the generated code.
pub fn map_paths(text: &str, f: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut token = String::new();
    let flush = |token: &mut String, out: &mut String| {
        if !token.is_empty() {
            out.push_str(&f(token));
            token.clear();
        }
    };
    for ch in text.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == ':' {
            token.push(ch);
        } else {
            flush(&mut token, &mut out);
            out.push(ch);
        }
    }
    flush(&mut token, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_top_level_arguments() {
        assert_eq!(split("crate::H"), ("crate::H", vec![]));
        assert_eq!(split("crate::H<crate::A>"), ("crate::H", vec!["crate::A"]));
        assert_eq!(
            split("crate::H<crate::A, Vec<(u8, crate::B)>, [u8; 2]>"),
            (
                "crate::H",
                vec!["crate::A", "Vec<(u8, crate::B)>", "[u8; 2]"]
            )
        );
        assert_eq!(
            split("crate::H<Box<dyn Fn(u8) -> u8>, X>"),
            ("crate::H", vec!["Box<dyn Fn(u8) -> u8>", "X"])
        );
        assert_eq!(split("Fn(Vec<u8>) -> u8"), ("Fn(Vec<u8>) -> u8", vec![]));
        assert_eq!(split("crate::H<>"), ("crate::H", vec![]));
        assert_eq!(base("crate::H<crate::A>"), "crate::H");
        assert!(is_generic("crate::H<crate::A>"));
        assert!(!is_generic("crate::H"));
    }

    #[test]
    fn wildcards_match_any_argument_in_their_position() {
        assert!(matches("crate::H", "crate::H"));
        assert!(!matches("crate::H", "crate::G"));
        assert!(matches("crate::H<crate::A>", "crate::H<crate::A>"));
        assert!(!matches("crate::H<crate::A>", "crate::H<crate::B>"));
        assert!(matches("crate::H<_>", "crate::H<crate::B>"));
        assert!(matches("crate::H<_, u8>", "crate::H<crate::B, u8>"));
        assert!(!matches("crate::H<_, u8>", "crate::H<crate::B, u16>"));
        assert!(!matches("crate::H<_>", "crate::H<crate::A, crate::B>"));
        assert!(!matches("crate::H<_>", "crate::G<crate::A>"));
        assert!(!matches("crate::H<crate::A>", "crate::H<_>"));
        assert!(is_pattern("crate::H<_>"));
        assert!(!is_pattern("crate::H<crate::A>"));
    }

    #[test]
    fn impl_parameters_become_wildcards() {
        let e = vec!["E".to_owned()];
        assert_eq!(wildcard_params("crate::L<E>", &e), "crate::L<_>");
        assert_eq!(wildcard_params("crate::L<E, u8>", &e), "crate::L<_, u8>");
        assert_eq!(wildcard_params("crate::L<Vec<E>>", &e), "crate::L<Vec<E>>");
        assert_eq!(
            wildcard_params("crate::L<crate::A>", &e),
            "crate::L<crate::A>"
        );
        assert_eq!(wildcard_params("crate::L", &e), "crate::L");
    }

    #[test]
    fn splits_named_alias_ids_outside_generic_arguments() {
        assert_eq!(split_alias("app::T"), None);
        assert_eq!(split_alias("app::T fast"), Some(("app::T", "fast")));
        assert_eq!(split_alias("app::H<app::A, app::B>"), None);
        assert_eq!(
            split_alias("app::H<app::A, app::B> fast"),
            Some(("app::H<app::A, app::B>", "fast"))
        );
        assert_eq!(split_alias("app::T my name"), Some(("app::T", "my name")));
    }

    #[test]
    fn maps_every_path_token() {
        let f = |p: &str| p.replace("crate::", "app::");
        assert_eq!(
            map_paths("crate::H<crate::A, Vec<crate::b::C>>", f),
            "app::H<app::A, Vec<app::b::C>>"
        );
        assert_eq!(
            map_paths("dyn crate::T + Send + 'a", f),
            "dyn app::T + Send + 'a"
        );
        assert_eq!(map_paths("", f), "");
    }
}
