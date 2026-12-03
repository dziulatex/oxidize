//! Shared state that behaves the same in every mode.
//!
//! In mode A every php-fpm worker is a separate process, so Rust statics are
//! per worker (and vanish when a worker is recycled). This store lives in a
//! named POSIX shared memory segment (`/dev/shm/oxidize-<uid>` by default), so
//! every process using the same name sees the same data: php-fpm workers, CLI
//! crons, Messenger consumers, RoadRunner/Swoole workers, the mode B server.
//! Same API everywhere, and PHP sees it too (`Oxidize\Shared`). Processes in
//! different containers share it only if they share /dev/shm (`--ipc`).
//!
//! Layout: `stripes` independent hash tables (linear probing inside a stripe),
//! each guarded by a process-shared lock that records its owner's pid, so a
//! worker killed while holding it (request_terminate_timeout) cannot wedge the
//! store. Values are JSON, so PHP and Rust read each other's writes.

use serde::{de::DeserializeOwned, Serialize};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Sizing of the region; fixed at creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedConfig {
    pub stripes: usize,
    pub slots_per_stripe: usize,
    pub key_max: usize,
    pub value_max: usize,
}

impl Default for SharedConfig {
    /// 64 × 128 slots, 4 KiB values: ~34 MiB of virtual memory, touched lazily.
    fn default() -> Self {
        Self { stripes: 64, slots_per_stripe: 128, key_max: 200, value_max: 4096 }
    }
}

impl SharedConfig {
    /// Defaults overridden by `OXIDIZE_SHARED_STRIPES`, `OXIDIZE_SHARED_SLOTS`
    /// (per stripe), `OXIDIZE_SHARED_VALUE_MAX`.
    pub fn from_env() -> Self {
        let get = |k: &str, d: usize| std::env::var(k).ok().and_then(|v| v.parse().ok()).filter(|v| *v > 0).unwrap_or(d);
        let d = Self::default();
        Self {
            stripes: get("OXIDIZE_SHARED_STRIPES", d.stripes),
            slots_per_stripe: get("OXIDIZE_SHARED_SLOTS", d.slots_per_stripe),
            key_max: d.key_max,
            value_max: get("OXIDIZE_SHARED_VALUE_MAX", d.value_max),
        }
    }

    fn slot_size(&self) -> usize {
        // state u32 | key_len u32 | val_len u32 | pad u32 | expires u64 | key | value, 8-aligned
        (24 + self.key_max + self.value_max + 7) & !7
    }

    fn stripe_size(&self) -> usize {
        8 + self.slots_per_stripe * self.slot_size()
    }

    /// Total size: one header page, then the stripes.
    pub fn bytes(&self) -> usize {
        HEADER + self.stripes * self.stripe_size()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharedError {
    KeyTooLong { len: usize, max: usize },
    ValueTooLarge { len: usize, max: usize },
    /// Every slot of the key's stripe holds a live entry.
    Full,
    Codec(String),
    Unavailable(String),
}

impl std::fmt::Display for SharedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SharedError::KeyTooLong { len, max } => write!(f, "shared key is {len} bytes, the maximum is {max}"),
            SharedError::ValueTooLarge { len, max } => {
                write!(f, "shared value is {len} bytes, the maximum is {max} (OXIDIZE_SHARED_VALUE_MAX)")
            }
            SharedError::Full => write!(f, "shared store is full for this key's stripe (raise OXIDIZE_SHARED_SLOTS)"),
            SharedError::Codec(m) => write!(f, "shared value conversion failed: {m}"),
            SharedError::Unavailable(m) => write!(f, "shared store unavailable: {m}"),
        }
    }
}

impl std::error::Error for SharedError {}

/// Header page: magic, layout, ready flag. Stripes start after it.
const HEADER: usize = 4096;
const MAGIC: u64 = 0x4f58_495a_455f_5348; // "OXIZE_SH"
const LAYOUT_VERSION: u64 = 1;

const EMPTY: u32 = 0;
const USED: u32 = 1;
const TOMBSTONE: u32 = 2;

struct Region {
    base: *mut u8,
    cfg: SharedConfig,
}

// SAFETY: the region is only accessed through stripe locks (see `with_stripe`),
// which serialize all reads and writes of a stripe across threads and processes.
unsafe impl Send for Region {}
unsafe impl Sync for Region {}

static REGION: OnceLock<Result<Region, String>> = OnceLock::new();

/// Name of the POSIX shared memory segment (`/dev/shm/<name>`): every process
/// that uses the same name shares the store, whether forked from one master
/// (php-fpm) or unrelated (CLI crons, Messenger consumers, RoadRunner workers).
/// `OXIDIZE_SHARED_NAME`, default `/oxidize`. Give each app on a host its own
/// name. The same name must be used by every process of the app, whatever user
/// it runs as (php-fpm's master is often root, crons www-data).
pub fn default_name() -> String {
    std::env::var("OXIDIZE_SHARED_NAME").unwrap_or_else(|_| "/oxidize".to_string())
}

/// Permissions of a newly created segment: `OXIDIZE_SHARED_MODE` (octal, e.g.
/// `0660` when the php-fpm master and crons run as different users of one
/// group), default `0600`. Applied with fchmod, so umask does not interfere.
fn segment_mode() -> libc::mode_t {
    std::env::var("OXIDIZE_SHARED_MODE")
        .ok()
        .and_then(|m| libc::mode_t::from_str_radix(m.trim_start_matches("0o"), 8).ok())
        .unwrap_or(0o600)
}

/// Opens (or creates) the named segment. Call it before forking (the extension
/// does this in MINIT); later calls are no-ops and report whether it is usable.
pub fn init(cfg: SharedConfig) -> Result<(), SharedError> {
    init_named(&default_name(), cfg)
}

pub fn init_named(name: &str, cfg: SharedConfig) -> Result<(), SharedError> {
    match REGION.get_or_init(|| map_named(name, cfg)) {
        Ok(_) => Ok(()),
        Err(e) => Err(SharedError::Unavailable(e.clone())),
    }
}

/// Removes the segment name (existing mappings keep working). Data otherwise
/// survives process restarts until reboot, like a local cache.
pub fn unlink(name: &str) -> Result<(), SharedError> {
    let c = std::ffi::CString::new(name).map_err(|e| SharedError::Unavailable(e.to_string()))?;
    // SAFETY: valid NUL-terminated name.
    if unsafe { libc::shm_unlink(c.as_ptr()) } == 0 {
        Ok(())
    } else {
        Err(SharedError::Unavailable(std::io::Error::last_os_error().to_string()))
    }
}

fn layout_words(cfg: &SharedConfig) -> [u64; 4] {
    [cfg.stripes as u64, cfg.slots_per_stripe as u64, cfg.key_max as u64, cfg.value_max as u64]
}

fn map_named(name: &str, cfg: SharedConfig) -> Result<Region, String> {
    let len = cfg.bytes();
    let cname = std::ffi::CString::new(name).map_err(|e| format!("invalid shared name {name:?}: {e}"))?;
    // Try to create it exclusively: the creator writes the header.
    // SAFETY: plain libc calls on a valid name; results are checked.
    let (fd, created) = unsafe {
        let fd = libc::shm_open(cname.as_ptr(), libc::O_CREAT | libc::O_EXCL | libc::O_RDWR, 0o600);
        if fd >= 0 {
            (fd, true)
        } else if std::io::Error::last_os_error().raw_os_error() == Some(libc::EEXIST) {
            (libc::shm_open(cname.as_ptr(), libc::O_RDWR, 0), false)
        } else {
            (-1, false)
        }
    };
    if fd < 0 {
        let e = std::io::Error::last_os_error();
        let hint = if e.raw_os_error() == Some(libc::EACCES) {
            " (created by another user: set OXIDIZE_SHARED_MODE, e.g. 0660, for php-fpm and the CLI)"
        } else {
            ""
        };
        return Err(format!("shm_open({name}) failed: {e}{hint}"));
    }
    let close = |fd| unsafe { libc::close(fd) };
    if created && (unsafe { libc::fchmod(fd, segment_mode()) } != 0 || unsafe { libc::ftruncate(fd, len as libc::off_t) } != 0) {
        let e = std::io::Error::last_os_error();
        close(fd);
        let _ = unlink(name);
        return Err(format!("sizing {name} to {len} bytes failed: {e}"));
    }
    if !created {
        // Wait for the creator to size it (ftruncate happens right after create).
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        for _ in 0..1000 {
            if unsafe { libc::fstat(fd, &mut st) } == 0 && st.st_size as usize >= len {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        if (st.st_size as usize) < len {
            close(fd);
            return Err(format!(
                "{name} exists with {} bytes, this configuration needs {len}: another app or an older layout uses the name (set OXIDIZE_SHARED_NAME or remove /dev/shm{name})",
                st.st_size
            ));
        }
    }
    // SAFETY: shared mapping of a sized fd; checked for failure.
    let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd, 0) };
    close(fd);
    if ptr == libc::MAP_FAILED {
        return Err(format!("mmap of {name} failed: {}", std::io::Error::last_os_error()));
    }
    let base = ptr.cast::<u8>();
    // Header: [magic, version, stripes, slots, key_max, value_max], ready flag at 64.
    let words = base.cast::<u64>();
    // SAFETY: the header page is inside the mapping; the ready flag is an aligned u32.
    let ready = unsafe { &*(base.add(64).cast::<AtomicU32>()) };
    let layout = layout_words(&cfg);
    if created {
        unsafe {
            words.write(MAGIC);
            words.add(1).write(LAYOUT_VERSION);
            for (i, w) in layout.iter().enumerate() {
                words.add(2 + i).write(*w);
            }
        }
        ready.store(1, Ordering::Release);
    } else {
        for _ in 0..1000 {
            if ready.load(Ordering::Acquire) == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let found: Vec<u64> = (0..6).map(|i| unsafe { words.add(i).read() }).collect();
        if ready.load(Ordering::Acquire) != 1 || found[0] != MAGIC || found[1] != LAYOUT_VERSION || found[2..] != layout {
            unsafe { libc::munmap(ptr, len) };
            return Err(format!(
                "{name} has a different layout {:?} than this configuration {layout:?} (set OXIDIZE_SHARED_NAME or remove /dev/shm{name})",
                &found[2..]
            ));
        }
    }
    Ok(Region { base: unsafe { base.add(HEADER) }, cfg })
}

fn region() -> Result<&'static Region, SharedError> {
    REGION
        .get_or_init(|| map_named(&default_name(), SharedConfig::from_env()))
        .as_ref()
        .map_err(|e| SharedError::Unavailable(e.clone()))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn hash(key: &[u8]) -> u64 {
    // FNV-1a: stable across processes and builds (std's hasher is randomized).
    key.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

fn process_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks for existence/permission.
    pid != 0 && (unsafe { libc::kill(pid as libc::pid_t, 0) } == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

/// Raw view of one stripe: the lock word followed by its slots.
struct Stripe<'r> {
    base: *mut u8,
    cfg: &'r SharedConfig,
}

impl Stripe<'_> {
    fn lock(&self) -> &AtomicU32 {
        // SAFETY: the first 4 bytes of a stripe are its lock word, 8-aligned (mmap is page-aligned).
        unsafe { &*(self.base.cast::<AtomicU32>()) }
    }

    fn slot(&self, i: usize) -> *mut u8 {
        // SAFETY: i < slots_per_stripe, so the slot lies inside this stripe.
        unsafe { self.base.add(8 + i * self.cfg.slot_size()) }
    }

    fn read_u32(p: *mut u8, off: usize) -> u32 {
        // SAFETY: offsets are within the 24-byte slot header; header is 8-aligned.
        unsafe { p.add(off).cast::<u32>().read() }
    }

    fn write_u32(p: *mut u8, off: usize, v: u32) {
        // SAFETY: as in read_u32.
        unsafe { p.add(off).cast::<u32>().write(v) }
    }

    fn find(&self, key: &[u8], start: usize) -> (Option<usize>, Option<usize>) {
        // Returns (index holding the key, first reusable index).
        let n = self.cfg.slots_per_stripe;
        let mut free = None;
        let t = now();
        for step in 0..n {
            let i = (start + step) % n;
            let p = self.slot(i);
            match Self::read_u32(p, 0) {
                EMPTY => return (None, free.or(Some(i))),
                TOMBSTONE => {
                    free.get_or_insert(i);
                }
                _ => {
                    // SAFETY: expires lives at offset 16 (8-aligned).
                    let expires = unsafe { p.add(16).cast::<u64>().read() };
                    let klen = Self::read_u32(p, 4) as usize;
                    // SAFETY: klen <= key_max was enforced on write.
                    let k = unsafe { std::slice::from_raw_parts(p.add(24), klen) };
                    if expires != 0 && expires <= t {
                        Self::write_u32(p, 0, TOMBSTONE);
                        free.get_or_insert(i);
                        if k == key {
                            return (None, free);
                        }
                    } else if k == key {
                        return (Some(i), free);
                    }
                }
            }
        }
        (None, free)
    }

    fn value(&self, i: usize) -> Vec<u8> {
        let p = self.slot(i);
        let vlen = Self::read_u32(p, 8) as usize;
        // SAFETY: vlen <= value_max was enforced on write.
        unsafe { std::slice::from_raw_parts(p.add(24 + self.cfg.key_max), vlen).to_vec() }
    }

    fn put(&self, i: usize, key: &[u8], value: &[u8], expires: u64) {
        let p = self.slot(i);
        // SAFETY: lengths were checked against key_max/value_max by the caller.
        unsafe {
            std::ptr::copy_nonoverlapping(key.as_ptr(), p.add(24), key.len());
            std::ptr::copy_nonoverlapping(value.as_ptr(), p.add(24 + self.cfg.key_max), value.len());
            p.add(16).cast::<u64>().write(expires);
        }
        Self::write_u32(p, 4, key.len() as u32);
        Self::write_u32(p, 8, value.len() as u32);
        Self::write_u32(p, 0, USED);
    }
}

thread_local! {
    static IN_STRIPE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with the key's stripe locked (across threads and processes).
fn with_stripe<R>(key: &[u8], f: impl FnOnce(&Stripe<'_>, usize) -> R) -> Result<R, SharedError> {
    if IN_STRIPE.with(|c| c.get()) {
        return Err(SharedError::Unavailable("the shared store was used inside an update() closure".into()));
    }
    let r = region()?;
    if key.len() > r.cfg.key_max {
        return Err(SharedError::KeyTooLong { len: key.len(), max: r.cfg.key_max });
    }
    let h = hash(key);
    let s = (h % r.cfg.stripes as u64) as usize;
    // SAFETY: s < stripes, so the stripe lies inside the mapping.
    let stripe = Stripe { base: unsafe { r.base.add(s * r.cfg.stripe_size()) }, cfg: &r.cfg };
    let me = std::process::id();
    let lock = stripe.lock();
    let mut spins = 0u32;
    loop {
        match lock.compare_exchange(0, me, Ordering::Acquire, Ordering::Relaxed) {
            Ok(_) => break,
            Err(owner) if owner == me => {
                // Another thread of this process; wait for it.
                std::thread::yield_now();
            }
            Err(owner) => {
                spins += 1;
                if spins.is_multiple_of(1024) && !process_alive(owner) {
                    // The owner died holding the lock (killed worker): take it over.
                    let _ = lock.compare_exchange(owner, 0, Ordering::AcqRel, Ordering::Relaxed);
                }
                std::thread::yield_now();
            }
        }
    }
    struct Unlock<'a>(&'a AtomicU32);
    impl Drop for Unlock<'_> {
        fn drop(&mut self) {
            IN_STRIPE.with(|c| c.set(false));
            self.0.store(0, Ordering::Release);
        }
    }
    IN_STRIPE.with(|c| c.set(true));
    let _guard = Unlock(lock);
    let start = (h / r.cfg.stripes as u64 % r.cfg.slots_per_stripe as u64) as usize;
    Ok(f(&stripe, start))
}

fn expires_at(ttl_secs: u64) -> u64 {
    if ttl_secs == 0 { 0 } else { now() + ttl_secs }
}

/// Raw JSON bytes of `key`, if present and not expired.
pub fn get_raw(key: &str) -> Result<Option<Vec<u8>>, SharedError> {
    with_stripe(key.as_bytes(), |s, start| s.find(key.as_bytes(), start).0.map(|i| s.value(i)))
}

/// Stores raw JSON bytes; `ttl_secs = 0` = no expiry.
pub fn set_raw(key: &str, value: &[u8], ttl_secs: u64) -> Result<(), SharedError> {
    let max = region()?.cfg.value_max;
    if value.len() > max {
        return Err(SharedError::ValueTooLarge { len: value.len(), max });
    }
    with_stripe(key.as_bytes(), |s, start| match s.find(key.as_bytes(), start) {
        (Some(i), _) | (None, Some(i)) => {
            s.put(i, key.as_bytes(), value, expires_at(ttl_secs));
            Ok(())
        }
        (None, None) => Err(SharedError::Full),
    })?
}

pub fn delete(key: &str) -> Result<bool, SharedError> {
    with_stripe(key.as_bytes(), |s, start| match s.find(key.as_bytes(), start).0 {
        Some(i) => {
            Stripe::write_u32(s.slot(i), 0, TOMBSTONE);
            true
        }
        None => false,
    })
}

pub fn get<T: DeserializeOwned>(key: &str) -> Result<Option<T>, SharedError> {
    match get_raw(key)? {
        Some(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| SharedError::Codec(e.to_string())),
        None => Ok(None),
    }
}

pub fn set<T: Serialize + ?Sized>(key: &str, value: &T, ttl_secs: u64) -> Result<(), SharedError> {
    let bytes = serde_json::to_vec(value).map_err(|e| SharedError::Codec(e.to_string()))?;
    set_raw(key, &bytes, ttl_secs)
}

/// Atomic read-modify-write: no other thread or process touches `key`'s
/// stripe while `f` runs. Keep `f` short and never call PHP from it.
pub fn update<T: Serialize + DeserializeOwned>(
    key: &str,
    ttl_secs: u64,
    f: impl FnOnce(Option<T>) -> T,
) -> Result<T, SharedError> {
    let max = region()?.cfg.value_max;
    with_stripe(key.as_bytes(), |s, start| {
        let (found, free) = s.find(key.as_bytes(), start);
        let current = match found {
            Some(i) => Some(serde_json::from_slice(&s.value(i)).map_err(|e| SharedError::Codec(e.to_string()))?),
            None => None,
        };
        let next = f(current);
        let bytes = serde_json::to_vec(&next).map_err(|e| SharedError::Codec(e.to_string()))?;
        if bytes.len() > max {
            return Err(SharedError::ValueTooLarge { len: bytes.len(), max });
        }
        let i = found.or(free).ok_or(SharedError::Full)?;
        s.put(i, key.as_bytes(), &bytes, expires_at(ttl_secs));
        Ok(next)
    })?
}

/// Atomically adds `by` to an integer (missing = 0) and returns the new value.
pub fn increment(key: &str, by: i64) -> Result<i64, SharedError> {
    update(key, 0, |v: Option<i64>| v.unwrap_or(0) + by)
}

pub fn config() -> Result<SharedConfig, SharedError> {
    region().map(|r| r.cfg)
}
