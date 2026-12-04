//! Slot validation and segment policy, on heap memory (no shared memory needed).
//! Cross-process behaviour (locks, ownership, layout) is in tests/shared_tests.rs.

use super::segment::{check_owner, name_for_project, parse_mode, Stat, CORRUPT_OFFSET};
use super::*;
use proptest::prelude::*;

const CFG: SharedConfig = SharedConfig {
    stripes: 1,
    slots_per_stripe: 8,
    key_max: 16,
    value_max: 32,
};

/// A region over a heap buffer of exactly the segment's size.
struct HeapRegion {
    _buf: Vec<u64>,
    region: Region,
}

fn heap_region() -> HeapRegion {
    let mut buf = vec![0u64; CFG.bytes() / 8];
    let header = buf.as_mut_ptr().cast::<u8>();
    let region = Region {
        header,
        base: unsafe { header.add(HEADER) },
        cfg: CFG,
        name: "heap".into(),
    };
    HeapRegion { _buf: buf, region }
}

impl HeapRegion {
    fn stripe(&self) -> Stripe<'_> {
        Stripe {
            base: self.region.stripe_base(0),
            region: &self.region,
        }
    }

    fn corrupt_count(&self) -> u64 {
        self.region.counter(CORRUPT_OFFSET).load(Ordering::Relaxed)
    }
}

/// Writes a raw slot header the way a buggy or hostile process could.
fn raw_slot(s: &Stripe<'_>, i: usize, state: u32, key: &[u8], klen: u32, vlen: u32) {
    let p = s.slot(i);
    unsafe { std::ptr::copy_nonoverlapping(key.as_ptr(), p.add(24), key.len().min(CFG.key_max)) };
    Stripe::write_u32(p, 0, state);
    Stripe::write_u32(p, 4, klen);
    Stripe::write_u32(p, 8, vlen);
}

#[test]
fn a_value_length_past_the_slot_is_dropped_not_read() {
    // Before: value() trusted vlen and read u32::MAX bytes past the mapping.
    let h = heap_region();
    let s = h.stripe();
    raw_slot(&s, 0, USED, b"k", 1, u32::MAX);
    assert_eq!(
        s.find(b"k", 0),
        (None, Some(0)),
        "the key is not found, its slot is reusable"
    );
    assert_eq!(Stripe::read_u32(s.slot(0), 0), TOMBSTONE);
    assert_eq!(h.corrupt_count(), 1);
}

#[test]
fn a_key_length_past_the_slot_is_dropped_not_read() {
    let h = heap_region();
    let s = h.stripe();
    raw_slot(&s, 0, USED, b"k", u32::MAX, 1);
    raw_slot(&s, 1, 7, b"k", 1, 1); // unknown state
    assert_eq!(s.find(b"k", 0), (None, Some(0)));
    assert_eq!(h.corrupt_count(), 2);
}

#[test]
fn lengths_at_the_limit_are_valid() {
    let h = heap_region();
    let s = h.stripe();
    let key = [b'a'; 16];
    s.put(3, &key, &[b'v'; 32], 0);
    assert_eq!(s.find(&key, 3).0, Some(3));
    assert_eq!(s.value(3), vec![b'v'; 32]);
    assert_eq!(h.corrupt_count(), 0);
}

#[test]
fn clear_empties_every_slot() {
    let h = heap_region();
    let s = h.stripe();
    for i in 0..CFG.slots_per_stripe {
        s.put(i, format!("k{i}").as_bytes(), b"1", 0);
    }
    s.clear();
    assert!((0..CFG.slots_per_stripe).all(|i| Stripe::read_u32(s.slot(i), 0) == EMPTY));
}

proptest! {
    /// Whatever bytes another process leaves in the slot headers, lookups stay
    /// inside the slots, a valid entry written afterwards is found with its
    /// value, and every invalid header is counted once and dropped.
    #[test]
    fn arbitrary_slot_headers_never_escape_the_slot(
        headers in proptest::collection::vec((0u32..4, any::<u32>(), any::<u32>()), CFG.slots_per_stripe),
        start in 0usize..8,
    ) {
        let h = heap_region();
        let s = h.stripe();
        let mut invalid = 0;
        for (i, (state, klen, vlen)) in headers.iter().enumerate() {
            raw_slot(&s, i, *state, b"probe", *klen, *vlen);
            if *state != EMPTY && *state != TOMBSTONE && (*state != USED || *klen as usize > CFG.key_max || *vlen as usize > CFG.value_max) {
                invalid += 1;
            }
        }
        // Scan everything (no early EMPTY stop) by looking up from each start.
        let (found, free) = s.find(b"probe-missing", start);
        prop_assert!(found.is_none());
        for i in 0..CFG.slots_per_stripe {
            let _ = s.find(b"probe", i);
            if let (Some(j), _) = s.find(b"probe", i) {
                prop_assert!(s.value(j).len() <= CFG.value_max);
            }
        }
        prop_assert!(h.corrupt_count() <= invalid);
        if let Some(i) = free {
            s.put(i, b"fresh", b"\"v\"", 0);
            let (j, _) = s.find(b"fresh", start);
            prop_assert_eq!(j.map(|j| s.value(j)), Some(b"\"v\"".to_vec()));
        }
    }
}

fn st(uid: u32, gid: u32, mode: u32) -> Stat {
    Stat {
        uid,
        gid,
        mode: 0o100000 | mode,
    }
}

#[test]
fn owner_check_accepts_own_and_root_segments_without_extra_write_bits() {
    assert!(check_owner("/n", st(1000, 1000, 0o600), 1000, &[1000], 0o600).is_ok());
    assert!(
        check_owner("/n", st(0, 0, 0o600), 1000, &[1000], 0o600).is_ok(),
        "root-owned: a local user cannot forge it"
    );
    assert!(check_owner("/n", st(1000, 50, 0o660), 1000, &[50], 0o660).is_ok());
}

#[test]
fn owner_check_refuses_world_writable_and_foreign_segments() {
    // The squat: a 0666 segment, whoever owns it, under the default 0600.
    let e = check_owner("/n", st(1000, 1000, 0o666), 1000, &[1000], 0o600).unwrap_err();
    assert!(
        e.contains("refusing /dev/shm/n") && e.contains("0666"),
        "{e}"
    );
    assert!(check_owner("/n", st(1001, 1001, 0o666), 1000, &[1000], 0o600).is_err());
    assert!(
        check_owner("/n", st(1001, 1001, 0o600), 1000, &[1000], 0o600).is_err(),
        "another user's segment"
    );
    assert!(
        check_owner("/n", st(1000, 1000, 0o660), 1000, &[1000], 0o600).is_err(),
        "group write not configured"
    );
    assert!(
        check_owner("/n", st(1001, 50, 0o660), 1000, &[1000], 0o660).is_err(),
        "group write, but not our group"
    );
    assert!(
        check_owner("/n", st(1001, 50, 0o666), 1000, &[50], 0o660).is_err(),
        "o+w beyond the configured mode"
    );
}

#[test]
fn owner_check_allows_a_shared_group_when_configured() {
    assert!(check_owner("/n", st(33, 50, 0o660), 1000, &[1000, 50], 0o660).is_ok());
    assert!(
        check_owner("/n", st(33, 33, 0o666), 1000, &[1000], 0o666).is_ok(),
        "explicitly world-shared (warned)"
    );
}

#[test]
fn modes_parse_as_octal_and_reject_garbage() {
    assert_eq!(parse_mode("0660"), Some(0o660));
    assert_eq!(parse_mode("0o600"), Some(0o600));
    assert_eq!(parse_mode("666"), Some(0o666));
    assert_eq!(parse_mode("0999"), None);
    assert_eq!(parse_mode("07777"), None);
}

#[test]
fn default_names_are_per_project_and_agree_between_modes() {
    let root = std::env::temp_dir().join(format!("oxidize-name-{}", std::process::id()));
    let (a, b) = (root.join("a"), root.join("b"));
    for p in [&a, &b] {
        std::fs::create_dir_all(p.join("public")).unwrap();
        std::fs::create_dir_all(p.join("vendor/bin")).unwrap();
        std::fs::create_dir_all(p.join("vendor/acme/lib")).unwrap();
        std::fs::write(p.join("composer.json"), "{}").unwrap();
        std::fs::write(p.join("vendor/acme/lib/composer.json"), "{}").unwrap();
    }
    let name = name_for_project(&a);
    assert!(
        name.starts_with("/oxidize-") && name.len() == "/oxidize-".len() + 16,
        "{name}"
    );
    assert_ne!(
        name,
        name_for_project(&b),
        "two apps of one user get two stores"
    );
    // kernel.project_dir (bundle), the front controller's directory (mode B
    // server), php-fpm's working directory and vendor scripts: one store.
    assert_eq!(name_for_project(&a.join("public")), name);
    assert_eq!(name_for_project(&a.join("vendor/bin")), name);
    assert_eq!(name_for_project(&a.join("vendor/acme/lib")), name);
    std::fs::remove_dir_all(&root).unwrap();
}
