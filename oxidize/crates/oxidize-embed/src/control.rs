//! Clearing PHP state from Rust, at increasing depth.

/// A control operation. On the pool ([`PhpWorker::control`](crate::PhpWorker::control))
/// it rolls across the PHP threads without failing requests: a busy thread
/// finishes its current job or scope first, the others keep serving. In a
/// scope only [`PhpScope::reset_services`](crate::PhpScope::reset_services)
/// applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PhpControl {
    /// Symfony's `services_resetter`: every `kernel.reset` service. Thread by thread.
    ResetServices,
    /// `Kernel::shutdown()` + `boot()`: a new container, every service created
    /// again. Thread by thread.
    RebootKernel,
    /// `cache:clear` (with warm-up) once, inside the engine, then every thread
    /// reboots onto the new cache. The other threads pause (requests queue,
    /// they do not fail) while the cache is rebuilt.
    ClearCache,
    /// `opcache_reset()`; OPcache's memory is shared by all threads, so once.
    /// OPcache resets when a request starts and nothing else runs, so the
    /// other threads pause outside their engine request meanwhile, and every
    /// thread boots its kernel again (requests queue, they do not fail).
    OpcacheReset,
    /// A full engine request restart (`php_request_shutdown` +
    /// `php_request_startup`, as after a fatal error) and a new kernel:
    /// statics, user classes and functions are gone. Thread by thread.
    RestartEngine,
}

impl PhpControl {
    pub const ALL: [PhpControl; 5] = [
        Self::ResetServices,
        Self::RebootKernel,
        Self::ClearCache,
        Self::OpcacheReset,
        Self::RestartEngine,
    ];

    /// The operation's name (`reset_services`, `reboot_kernel`, `clear_cache`,
    /// `opcache_reset`, `restart_engine`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ResetServices => "reset_services",
            Self::RebootKernel => "reboot_kernel",
            Self::ClearCache => "clear_cache",
            Self::OpcacheReset => "opcache_reset",
            Self::RestartEngine => "restart_engine",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|op| op.as_str() == name)
    }
}

impl std::fmt::Display for PhpControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::PhpControl;

    #[test]
    fn names_round_trip() {
        for op in PhpControl::ALL {
            assert_eq!(PhpControl::parse(op.as_str()), Some(op));
        }
        assert_eq!(PhpControl::parse("nope"), None);
    }
}
