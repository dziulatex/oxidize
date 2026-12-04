//! Fuzzing entry point (feature `fuzzing`, used by `oxidize/fuzz`): the
//! store's slot logic over arbitrary segment bytes in a heap buffer of
//! exactly the segment's size, so an access outside the mapping is an
//! out-of-bounds heap access the sanitizer reports. The stripe locks are not
//! taken (their bytes are never touched); everything else is the code the
//! store runs: `find`, `value`, `put`, expiry and corruption handling.

use super::{
    segment::CORRUPT_OFFSET, stripe_delete, stripe_get, stripe_of, stripe_set, Region,
    SharedConfig, SharedError, HEADER,
};
use std::sync::atomic::Ordering;

/// A segment in heap memory, filled with arbitrary bytes.
pub struct HeapSegment {
    buf: Vec<u64>,
    cfg: SharedConfig,
}

impl HeapSegment {
    /// `bytes` fill the stripes (repeated to cover the whole segment, the
    /// stripe mutexes excepted); the header page stays zeroed.
    pub fn new(cfg: SharedConfig, bytes: &[u8]) -> Self {
        let mut buf = vec![0u64; cfg.bytes().div_ceil(8)];
        assert_eq!(buf.len() * 8, cfg.bytes(), "the segment size is 8-aligned");
        if !bytes.is_empty() {
            // SAFETY: the buffer holds cfg.bytes() initialized bytes.
            let all = unsafe {
                std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), cfg.bytes())
            };
            for (i, b) in all[HEADER..].iter_mut().enumerate() {
                if i % cfg.stripe_size() >= super::lock::STRIPE_HEADER {
                    *b = bytes[i % bytes.len()];
                }
            }
        }
        Self { buf, cfg }
    }

    fn region(&mut self) -> Region {
        let header = self.buf.as_mut_ptr().cast::<u8>();
        Region {
            header,
            // SAFETY: the buffer is cfg.bytes() long, more than one header page.
            base: unsafe { header.add(HEADER) },
            cfg: self.cfg,
            name: "fuzz".into(),
        }
    }

    pub fn get(&mut self, key: &[u8]) -> Option<Vec<u8>> {
        let r = self.region();
        let (s, start) = stripe_of(&r, key);
        stripe_get(&s, start, key)
    }

    /// `expires`: a Unix time (0 = never), as stored in the slot.
    pub fn set(&mut self, key: &[u8], value: &[u8], expires: u64) -> Result<(), SharedError> {
        if key.len() > self.cfg.key_max || value.len() > self.cfg.value_max {
            return Err(SharedError::ValueTooLarge {
                len: value.len(),
                max: self.cfg.value_max,
            });
        }
        let r = self.region();
        let (s, start) = stripe_of(&r, key);
        stripe_set(&s, start, key, value, expires)
    }

    pub fn delete(&mut self, key: &[u8]) -> bool {
        let r = self.region();
        let (s, start) = stripe_of(&r, key);
        stripe_delete(&s, start, key)
    }

    /// Slots dropped as corrupt so far.
    pub fn corrupt(&mut self) -> u64 {
        self.region()
            .counter(CORRUPT_OFFSET)
            .load(Ordering::Relaxed)
    }
}
