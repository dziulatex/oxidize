//! The shared store's slot logic over arbitrary segment bytes (what another
//! process with access to `/dev/shm` could leave there): slot states, key
//! and value lengths, expiry stamps. The segment is a heap buffer of exactly
//! its size, so reading or writing outside it is an ASan error.
//!
//! Oracles: no panic, no out-of-bounds access; a value read back is never
//! longer than `value_max`; after a successful `set` the key reads back its
//! value until it is deleted or overwritten; `delete` of a key just set
//! reports it.
#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use oxidize::shared::fuzzing::HeapSegment;
use oxidize::shared::SharedConfig;

#[derive(Arbitrary, Debug)]
enum Op {
    Get(u8),
    Set(u8, Vec<u8>, bool),
    Delete(u8),
}

#[derive(Arbitrary, Debug)]
struct Input {
    stripes: u8,
    slots: u8,
    segment: Vec<u8>,
    keys: Vec<Vec<u8>>,
    ops: Vec<Op>,
}

fuzz_target!(|input: Input| {
    let cfg = SharedConfig {
        stripes: 1 + input.stripes as usize % 4,
        slots_per_stripe: 1 + input.slots as usize % 16,
        key_max: 24,
        value_max: 40,
    };
    let mut seg = HeapSegment::new(cfg, &input.segment);
    let key = |i: u8| -> Vec<u8> {
        input
            .keys
            .get(i as usize % input.keys.len().max(1))
            .cloned()
            .unwrap_or_else(|| vec![i])
    };
    // The model: what each key must read back (None = unknown, from the segment).
    let mut known: std::collections::HashMap<Vec<u8>, Option<Vec<u8>>> = Default::default();
    for op in input.ops.iter().take(64) {
        match op {
            Op::Get(k) => {
                let k = key(*k);
                let got = seg.get(&k);
                if let Some(v) = &got {
                    assert!(v.len() <= cfg.value_max);
                }
                if let Some(Some(expected)) = known.get(&k) {
                    assert_eq!(got.as_ref(), Some(expected), "key {k:?}");
                }
            }
            Op::Set(k, v, expired) => {
                let k = key(*k);
                // An expiry in the past (1) makes the entry invisible right away.
                let expires = if *expired { 1 } else { 0 };
                match seg.set(&k, v, expires) {
                    Ok(()) if !*expired => {
                        known.insert(k, Some(v.clone()));
                    }
                    Ok(()) => {
                        assert_eq!(seg.get(&k), None);
                        known.remove(&k);
                    }
                    Err(_) => {
                        known.remove(&k);
                    }
                }
            }
            Op::Delete(k) => {
                let k = key(*k);
                let deleted = seg.delete(&k);
                if let Some(Some(_)) = known.get(&k) {
                    assert!(deleted, "key {k:?} was set");
                }
                // Not asserted absent: the arbitrary segment may hold another
                // (valid) slot with the same key further along the probe.
                known.remove(&k);
            }
        }
    }
    let _ = seg.corrupt();
});
