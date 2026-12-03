//! Runtime helpers for compiled expressions: PHP-like truthiness for `not`, `and`,
//! `or` and `?:`, and the regex type behind `matches`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

#[cfg(feature = "regex")]
pub use regex::Regex;

/// Truthiness as in PHP: `false`, `0`, `0.0`, `""`, `"0"`, empty collections and
/// `None` are false.
pub trait Truthy {
    fn truthy(&self) -> bool;
}

/// Used by generated code: `truthy(&value)`.
pub fn truthy<T: Truthy + ?Sized>(value: &T) -> bool {
    value.truthy()
}

impl Truthy for bool {
    fn truthy(&self) -> bool {
        *self
    }
}

macro_rules! numbers {
    ($($t:ty),*) => {$(
        impl Truthy for $t {
            fn truthy(&self) -> bool {
                *self != (0 as $t)
            }
        }
    )*};
}
numbers!(i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize, f32, f64);

impl Truthy for str {
    fn truthy(&self) -> bool {
        !(self.is_empty() || self == "0")
    }
}

impl Truthy for String {
    fn truthy(&self) -> bool {
        self.as_str().truthy()
    }
}

impl<T: Truthy + ?Sized> Truthy for &T {
    fn truthy(&self) -> bool {
        (**self).truthy()
    }
}

impl<T> Truthy for Option<T> {
    fn truthy(&self) -> bool {
        self.is_some()
    }
}

impl<T> Truthy for Vec<T> {
    fn truthy(&self) -> bool {
        !self.is_empty()
    }
}

impl<T> Truthy for [T] {
    fn truthy(&self) -> bool {
        !self.is_empty()
    }
}

impl<K, V> Truthy for BTreeMap<K, V> {
    fn truthy(&self) -> bool {
        !self.is_empty()
    }
}

impl<K, V, S> Truthy for HashMap<K, V, S> {
    fn truthy(&self) -> bool {
        !self.is_empty()
    }
}

/// A service is always truthy (PHP objects are).
impl<T: ?Sized> Truthy for Arc<T> {
    fn truthy(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn php_truthiness() {
        assert!(truthy(&true) && !truthy(&false));
        assert!(truthy(&3u8) && !truthy(&0i64) && !truthy(&0.0f64));
        assert!(truthy("a") && !truthy("") && !truthy("0"));
        assert!(truthy(&String::from("x")));
        assert!(truthy(&Some(0)) && !truthy(&None::<u8>));
        assert!(truthy(&vec![1]) && !truthy(&Vec::<u8>::new()));
        assert!(!truthy(&BTreeMap::<u8, u8>::new()));
        assert!(truthy(&Arc::new(())));
    }

    #[cfg(feature = "regex")]
    #[test]
    fn regex_is_reexported() {
        assert!(Regex::new("(?i)^a").unwrap().is_match("Abc"));
    }
}
