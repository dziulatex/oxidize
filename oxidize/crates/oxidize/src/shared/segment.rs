//! Opening the named segment: its default name, permissions, ownership and
//! header (magic, layout, lock ABI, ready flag, counters).

use super::{hash, lock, Region, SharedConfig, HEADER};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

const MAGIC: u64 = 0x4f58_495a_455f_5348; // "OXIZE_SH"
/// 2: robust pthread mutexes per stripe (1: pid lock words), validated lengths.
pub(super) const LAYOUT_VERSION: u64 = 2;
/// Header words: magic, version, then these: stripes, slots, key_max, value_max, lock ABI.
const LAYOUT_WORDS: usize = 5;
pub(super) const READY_OFFSET: usize = 64;
pub(super) const RECOVERED_OFFSET: usize = 72;
pub(super) const CORRUPT_OFFSET: usize = 80;

/// The project set by the bundle, and the segment name derived from it.
static PROJECT: OnceLock<(PathBuf, String)> = OnceLock::new();

/// Sets the project the default segment name is derived from (the bundle
/// passes `kernel.project_dir` at every kernel boot; cheap after the first
/// call). The first call wins. Returns false when it does not decide the name:
/// `OXIDIZE_SHARED_NAME` is set, another project was set before, or the store
/// was already opened under another name (warned once on stderr).
pub fn set_project_dir(dir: &str) -> bool {
    if explicit_name().is_some() {
        return false;
    }
    let (first, name) =
        PROJECT.get_or_init(|| (PathBuf::from(dir), name_for_project(Path::new(dir))));
    if first.as_path() != Path::new(dir) && name_for_project(Path::new(dir)) != *name {
        return false;
    }
    match super::opened_name() {
        Some(open) if open != *name => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                crate::log::error(&format!("the shared store is already open as {open}, not {name} (project {dir}): it was used before the kernel booted; set OXIDIZE_SHARED_NAME for such processes"));
            });
            false
        }
        _ => true,
    }
}

fn explicit_name() -> Option<String> {
    std::env::var("OXIDIZE_SHARED_NAME")
        .ok()
        .filter(|n| !n.is_empty())
}

/// Name of the POSIX shared memory segment (`/dev/shm/<name>`): every process
/// that uses the same name shares the store. `OXIDIZE_SHARED_NAME` if set;
/// otherwise `/oxidize-<hash>` of the project directory, so two apps of one
/// user on a host never share a store by accident. The project is the one set
/// by [`set_project_dir`] (the bundle, at kernel boot), else the directory of
/// `OXIDIZE_FRONT_CONTROLLER` (mode B server), else the working directory
/// (php-fpm runs scripts in their directory); from there the nearest ancestor
/// with a `composer.json` (outside `vendor/`), like Symfony's project dir.
pub fn default_name() -> String {
    if let Some(name) = explicit_name() {
        return name;
    }
    if let Some((_, name)) = PROJECT.get() {
        return name.clone();
    }
    let start = std::env::var("OXIDIZE_FRONT_CONTROLLER")
        .ok()
        .and_then(|f| Path::new(&f).parent().map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("/"));
    name_for_project(&start)
}

/// `/oxidize-<16 hex>` for the project containing `dir` (see [`default_name`]).
pub fn name_for_project(dir: &Path) -> String {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let root = project_root(&dir);
    format!(
        "/oxidize-{:016x}",
        hash(root.as_os_str().as_encoded_bytes())
    )
}

fn project_root(dir: &Path) -> PathBuf {
    // Scripts under vendor/ (vendor/bin/phpunit) belong to the project above it.
    let outside_vendor = dir
        .ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == "vendor"))
        .and_then(Path::parent)
        .unwrap_or(dir);
    outside_vendor
        .ancestors()
        .find(|a| a.join("composer.json").is_file())
        .unwrap_or(outside_vendor)
        .to_path_buf()
}

pub(super) fn parse_mode(m: &str) -> Option<libc::mode_t> {
    libc::mode_t::from_str_radix(m.trim().trim_start_matches("0o"), 8)
        .ok()
        .filter(|m| *m <= 0o777)
}

/// Permissions of a newly created segment: `OXIDIZE_SHARED_MODE` (octal, e.g.
/// `0660` when the processes run as different users of one group), default
/// `0600`. Applied with fchmod, so umask does not interfere. Every process of
/// the app must use the same value: an existing segment with write bits the
/// configuration does not grant is refused.
pub(super) fn segment_mode() -> libc::mode_t {
    let mode = std::env::var("OXIDIZE_SHARED_MODE")
        .ok()
        .and_then(|m| parse_mode(&m))
        .unwrap_or(0o600);
    if mode & 0o007 != 0 {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| {
            crate::log::error(&format!("OXIDIZE_SHARED_MODE={mode:04o} lets every local user read or change the shared store; use 0660 with a common group"));
        });
    }
    mode
}

/// Owner and mode of an existing segment, as fstat reports them.
#[derive(Debug, Clone, Copy)]
pub(super) struct Stat {
    pub uid: libc::uid_t,
    pub gid: libc::gid_t,
    pub mode: libc::mode_t,
}

/// Refuses a segment another user could have created or can write (squatting:
/// pre-creating `/dev/shm/<name>` world-writable with a valid header to read or
/// poison the store). Accepted: owned by this user or root, with no write bit
/// beyond `configured`; owned by another user only if `configured` grants the
/// group write access and the segment's group is one of ours (or grants
/// everyone, which `segment_mode` warns about).
pub(super) fn check_owner(
    name: &str,
    st: Stat,
    euid: libc::uid_t,
    groups: &[libc::gid_t],
    configured: libc::mode_t,
) -> Result<(), String> {
    let mode = st.mode & 0o777;
    let extra_write = mode & 0o022 & !configured;
    let owner_ok = st.uid == euid
        || st.uid == 0
        || (configured & 0o020 != 0 && groups.contains(&st.gid))
        || configured & 0o002 != 0;
    if extra_write == 0 && owner_ok {
        return Ok(());
    }
    Err(format!(
        "refusing /dev/shm{name}: owned by uid {} gid {} with mode {mode:04o}, but this process runs as uid {euid} with OXIDIZE_SHARED_MODE {configured:04o}; another local user may have created it to read or poison the store. Remove it, or give every process of the app the same user (or OXIDIZE_SHARED_MODE=0660 and a common group)",
        st.uid, st.gid
    ))
}

fn current_groups() -> Vec<libc::gid_t> {
    // SAFETY: getgroups with a correctly sized buffer.
    unsafe {
        let n = libc::getgroups(0, std::ptr::null_mut());
        let mut groups = vec![0; n.max(0) as usize];
        let n = libc::getgroups(groups.len() as libc::c_int, groups.as_mut_ptr());
        groups.truncate(n.max(0) as usize);
        groups.push(libc::getegid());
        groups
    }
}

fn layout_words(cfg: &SharedConfig) -> [u64; LAYOUT_WORDS] {
    [
        cfg.stripes as u64,
        cfg.slots_per_stripe as u64,
        cfg.key_max as u64,
        cfg.value_max as u64,
        lock::abi_tag(),
    ]
}

pub(super) fn map_named(name: &str, cfg: SharedConfig) -> Result<Region, String> {
    let len = cfg.bytes();
    let cname =
        std::ffi::CString::new(name).map_err(|e| format!("invalid shared name {name:?}: {e}"))?;
    let configured = segment_mode();
    // Try to create it exclusively: the creator writes the header.
    // SAFETY: plain libc calls on a valid name; results are checked.
    let (fd, created) = unsafe {
        let fd = libc::shm_open(
            cname.as_ptr(),
            libc::O_CREAT | libc::O_EXCL | libc::O_RDWR,
            0o600,
        );
        if fd >= 0 {
            (fd, true)
        } else if std::io::Error::last_os_error().raw_os_error() == Some(libc::EEXIST) {
            (
                libc::shm_open(cname.as_ptr(), libc::O_RDWR | libc::O_NOFOLLOW, 0),
                false,
            )
        } else {
            (-1, false)
        }
    };
    if fd < 0 {
        let e = std::io::Error::last_os_error();
        let hint = if e.raw_os_error() == Some(libc::EACCES) {
            " (created by another user: run every process of the app as one user, or set OXIDIZE_SHARED_MODE=0660 and a common group)"
        } else {
            ""
        };
        return Err(format!("shm_open({name}) failed: {e}{hint}"));
    }
    let close = |fd| unsafe { libc::close(fd) };
    if created
        && (unsafe { libc::fchmod(fd, configured) } != 0
            || unsafe { libc::ftruncate(fd, len as libc::off_t) } != 0)
    {
        let e = std::io::Error::last_os_error();
        close(fd);
        let _ = super::unlink(name);
        return Err(format!("sizing {name} to {len} bytes failed: {e}"));
    }
    if !created {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd, &mut st) } != 0 {
            let e = std::io::Error::last_os_error();
            close(fd);
            return Err(format!("fstat of {name} failed: {e}"));
        }
        let owner = Stat {
            uid: st.st_uid,
            gid: st.st_gid,
            mode: st.st_mode,
        };
        if let Err(e) = check_owner(
            name,
            owner,
            unsafe { libc::geteuid() },
            &current_groups(),
            configured,
        ) {
            close(fd);
            return Err(e);
        }
        // Wait for the creator to size it (ftruncate happens right after create).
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
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            0,
        )
    };
    close(fd);
    if ptr == libc::MAP_FAILED {
        return Err(format!(
            "mmap of {name} failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let header = ptr.cast::<u8>();
    let region = Region {
        header,
        base: unsafe { header.add(HEADER) },
        cfg,
        name: name.to_string(),
    };
    let words = header.cast::<u64>();
    // SAFETY: the header page is inside the mapping; the ready flag is an aligned u32.
    let ready = unsafe { &*(header.add(READY_OFFSET).cast::<AtomicU32>()) };
    let layout = layout_words(&cfg);
    if created {
        unsafe {
            words.write(MAGIC);
            words.add(1).write(LAYOUT_VERSION);
            for (i, w) in layout.iter().enumerate() {
                words.add(2 + i).write(*w);
            }
        }
        for s in 0..cfg.stripes {
            // SAFETY: each stripe starts with STRIPE_HEADER bytes reserved for its mutex.
            if let Err(e) = unsafe { lock::init(region.stripe_base(s).cast()) } {
                unsafe { libc::munmap(ptr, len) };
                let _ = super::unlink(name);
                return Err(e);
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
        let found: Vec<u64> = (0..2 + LAYOUT_WORDS)
            .map(|i| unsafe { words.add(i).read() })
            .collect();
        if ready.load(Ordering::Acquire) != 1
            || found[0] != MAGIC
            || found[1] != LAYOUT_VERSION
            || found[2..] != layout
        {
            unsafe { libc::munmap(ptr, len) };
            return Err(format!(
                "{name} has a different layout (version {}, {:?}) than this build (version {LAYOUT_VERSION}, {layout:?}): an older Oxidize, another libc, or another app uses the name (set OXIDIZE_SHARED_NAME or remove /dev/shm{name})",
                found[1],
                &found[2..]
            ));
        }
    }
    Ok(region)
}
