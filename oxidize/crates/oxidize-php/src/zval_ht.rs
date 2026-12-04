//! Reads a PHP array's slots directly, the way `ZEND_HASH_FOREACH` does.
//!
//! The ext-php-rs iterator makes four engine calls per element, builds a key
//! zval and copies every UTF-8 key into a fresh `String`; here string keys are
//! borrowed from the bucket's own `zend_string`, which the array keeps alive
//! for as long as it is borrowed (no PHP code runs while Rust holds `&`).

use ext_php_rs::ffi::{IS_INDIRECT, IS_UNDEF, ZEND_MODULE_API_NO};
use ext_php_rs::types::{ZendHashTable, ZendStr, Zval};

/// `HASH_FLAG_PACKED` (Zend/zend_hash.h), unchanged since PHP 7.0.
const HASH_FLAG_PACKED: u8 = 1 << 2;
// A packed array stores bare zvals (`arPacked`) since PHP 8.2 (module API
// 20220829); before, it used buckets with a null key. build.rs refuses older
// PHP with a readable error; this assertion keeps the layout assumption tied
// to the headers the bindings were generated from.
const _: () = assert!(
    ZEND_MODULE_API_NO >= 20220829,
    "oxidize-php needs PHP >= 8.2"
);

/// An array key as PHP stores it: integer, or a (possibly non-UTF-8) string.
#[derive(Clone, Copy, Debug)]
pub enum Key<'a> {
    Long(i64),
    Str(&'a ZendStr),
}

fn type_of(z: &Zval) -> u32 {
    // SAFETY: every initialized zval has its type byte set; reading it is
    // always valid (IS_UNDEF is 0).
    u32::from(unsafe { z.u1.v.type_ })
}

/// Live elements of `ht` in order, skipping deleted slots (IS_UNDEF) and
/// following IS_INDIRECT slots (symbol tables), like `ZEND_HASH_FOREACH_*_IND`.
pub struct Entries<'a> {
    ht: &'a ZendHashTable,
    pos: u32,
    end: u32,
    packed: bool,
}

/// Whether slots are bare zvals (a packed array), not buckets.
fn zval_slots(ht: &ZendHashTable) -> bool {
    // SAFETY: `u.v.flags` is a plain field of an initialized array.
    (unsafe { ht.u.v.flags } & HASH_FLAG_PACKED) != 0
}

pub fn entries(ht: &ZendHashTable) -> Entries<'_> {
    // An uninitialized array has nNumUsed == 0, so no slot is ever read.
    Entries {
        ht,
        pos: 0,
        end: ht.nNumUsed,
        packed: zval_slots(ht),
    }
}

/// The first live element at or after slot `*pos`; `*pos` moves past it.
pub fn entry_at<'a>(ht: &'a ZendHashTable, pos: &mut u32) -> Option<(Key<'a>, &'a Zval)> {
    step(ht, zval_slots(ht), ht.nNumUsed, pos)
}

fn step<'a>(
    ht: &'a ZendHashTable,
    packed: bool,
    end: u32,
    pos: &mut u32,
) -> Option<(Key<'a>, &'a Zval)> {
    while *pos < end {
        let i = *pos;
        *pos += 1;
        // SAFETY: `i < end <= nNumUsed`, so slot `i` lies inside the array's
        // data (zvals when packed, buckets otherwise). A
        // bucket's non-null key is a valid zend_string owned by the array,
        // which outlives `'a` because `ht` is borrowed for `'a`.
        let (key, val): (Key<'a>, &'a Zval) = unsafe {
            if packed {
                (
                    Key::Long(i64::from(i)),
                    &*ht.__bindgen_anon_1.arPacked.add(i as usize),
                )
            } else {
                let b = &*ht.__bindgen_anon_1.arData.add(i as usize);
                let key = if b.key.is_null() {
                    Key::Long(b.h as i64)
                } else {
                    Key::Str(&*b.key)
                };
                (key, &b.val)
            }
        };
        match type_of(val) {
            IS_UNDEF => continue,
            IS_INDIRECT => {
                // SAFETY: an IS_INDIRECT slot points at a live zval (a CV
                // or property slot) owned by the same scope as the table.
                let target: &'a Zval = unsafe { &*val.value.zv };
                if type_of(target) == IS_UNDEF {
                    continue;
                }
                return Some((key, target));
            }
            _ => return Some((key, val)),
        }
    }
    None
}

impl<'a> Iterator for Entries<'a> {
    type Item = (Key<'a>, &'a Zval);

    fn next(&mut self) -> Option<Self::Item> {
        step(self.ht, self.packed, self.end, &mut self.pos)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, Some((self.end - self.pos) as usize))
    }
}

/// Live values of `ht` in order.
pub fn values(ht: &ZendHashTable) -> impl Iterator<Item = &Zval> {
    entries(ht).map(|(_, v)| v)
}

/// Whether the keys are exactly 0, 1, .., n-1 in order (a PHP list), which is
/// what ext-php-rs `has_sequential_keys` computes, without allocating.
pub fn is_list(ht: &ZendHashTable) -> bool {
    // SAFETY: plain field read of an initialized array.
    let packed = unsafe { ht.u.v.flags } & HASH_FLAG_PACKED != 0;
    if packed && ht.nNumUsed == ht.nNumOfElements {
        return true; // packed without holes: slot i holds key i
    }
    entries(ht)
        .enumerate()
        .all(|(i, (k, _))| matches!(k, Key::Long(n) if u64::try_from(n) == Ok(i as u64)))
}

/// Number of live elements (`zend_hash_num_elements`).
pub fn len(ht: &ZendHashTable) -> usize {
    ht.nNumOfElements as usize
}
