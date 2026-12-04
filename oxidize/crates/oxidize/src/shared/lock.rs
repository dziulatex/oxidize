//! Stripe locks: process-shared robust pthread mutexes living in the segment.
//!
//! When a holder dies (a php-fpm worker killed by request_terminate_timeout,
//! `kill -9`), the kernel marks the mutex and the next locker gets
//! `EOWNERDEAD`: it owns the lock, clears the stripe (its data may be half
//! written) and marks the mutex consistent. Owner death is detected by the
//! kernel, not by pid probing, so it is correct across PID namespaces
//! (containers sharing `/dev/shm` with `--ipc=container:`), and a live holder,
//! however long it keeps the lock (a slow `update()` closure), is never robbed.
//!
//! Robust mutexes are a Linux feature. Elsewhere (macOS: development only) the
//! mutex is process-shared but not robust: a process killed while holding a
//! stripe leaves that stripe locked until the segment is removed.

/// Bytes reserved for the mutex at the start of each stripe.
pub(super) const STRIPE_HEADER: usize = 64;

const _: () = assert!(std::mem::size_of::<libc::pthread_mutex_t>() <= STRIPE_HEADER);

/// Identifies the mutex ABI: processes with another libc (glibc vs musl) or
/// word size must not share a segment, the mutex layouts differ.
pub(super) fn abi_tag() -> u64 {
    let musl = u64::from(cfg!(target_env = "musl"));
    std::mem::size_of::<libc::pthread_mutex_t>() as u64 | (musl << 32)
}

/// How the lock was obtained.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Locked {
    Clean,
    /// The previous holder died with the lock: the protected data is suspect.
    #[cfg_attr(not(any(target_os = "linux", target_os = "android")), allow(dead_code))]
    OwnerDied,
}

/// Initializes a process-shared robust mutex at `m` (segment creator only).
///
/// # Safety
/// `m` must point to `STRIPE_HEADER` writable bytes, 8-aligned, not in use.
pub(super) unsafe fn init(m: *mut libc::pthread_mutex_t) -> Result<(), String> {
    let mut attr: libc::pthread_mutexattr_t = std::mem::zeroed();
    let mut rc = libc::pthread_mutexattr_init(&mut attr);
    if rc == 0 {
        rc = libc::pthread_mutexattr_setpshared(&mut attr, libc::PTHREAD_PROCESS_SHARED);
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if rc == 0 {
        rc = libc::pthread_mutexattr_setrobust(&mut attr, libc::PTHREAD_MUTEX_ROBUST);
    }
    if rc == 0 {
        rc = libc::pthread_mutex_init(m, &attr);
    }
    libc::pthread_mutexattr_destroy(&mut attr);
    if rc == 0 {
        Ok(())
    } else {
        Err(format!(
            "initializing a stripe lock failed: {}",
            std::io::Error::from_raw_os_error(rc)
        ))
    }
}

/// Blocks until the lock is held.
///
/// # Safety
/// `m` must point to a mutex initialized by [`init`], mapped in this process.
pub(super) unsafe fn lock(m: *mut libc::pthread_mutex_t) -> Result<Locked, String> {
    match libc::pthread_mutex_lock(m) {
        0 => Ok(Locked::Clean),
        #[cfg(any(target_os = "linux", target_os = "android"))]
        libc::EOWNERDEAD => Ok(Locked::OwnerDied),
        rc => Err(format!(
            "locking a shared store stripe failed: {}",
            std::io::Error::from_raw_os_error(rc)
        )),
    }
}

/// After `Locked::OwnerDied` and repairing the data: the mutex works normally again.
///
/// # Safety
/// The caller holds `m` (obtained with `Locked::OwnerDied`).
pub(super) unsafe fn consistent(m: *mut libc::pthread_mutex_t) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    libc::pthread_mutex_consistent(m);
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = m; // never reached: without robust mutexes there is no OwnerDied
}

/// # Safety
/// The caller holds `m`.
pub(super) unsafe fn unlock(m: *mut libc::pthread_mutex_t) {
    libc::pthread_mutex_unlock(m);
}
