//! The shared store: semantics, limits, and atomicity across forked processes
//! (which is how php-fpm workers share it in mode A).

use oxidize::shared::{self, SharedConfig, SharedError};
use proptest::prelude::*;

/// One segment per test process, removed by the last test (see unlink_at_exit).
fn test_name() -> String {
    std::env::var("OXIDIZE_TEST_SHM")
        .unwrap_or_else(|_| format!("/oxidize-test-{}", std::process::id()))
}

/// All tests share one region (one per process), and one test fills it up:
/// run them one at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

extern "C" fn unlink_test_segment() {
    let _ = shared::unlink(&test_name());
}

fn setup() -> std::sync::MutexGuard<'static, ()> {
    static CLEANUP: std::sync::Once = std::sync::Once::new();
    if std::env::var("OXIDIZE_TEST_SHM").is_err() {
        // SAFETY: registering a plain extern "C" fn.
        CLEANUP.call_once(|| unsafe {
            libc::atexit(unlink_test_segment);
        });
    }
    // Small stripes so "full" is reachable; first call wins for the whole binary.
    let _ = shared::init_named(
        &test_name(),
        SharedConfig {
            stripes: 4,
            slots_per_stripe: 64,
            key_max: 64,
            value_max: 256,
        },
    );
    SERIAL.lock().unwrap_or_else(|p| p.into_inner())
}

#[test]
fn set_get_delete_and_types() {
    let _serial = setup();
    shared::set("t:a", &vec![1, 2, 3], 0).unwrap();
    assert_eq!(shared::get::<Vec<i32>>("t:a").unwrap(), Some(vec![1, 2, 3]));
    assert_eq!(shared::get::<Vec<i32>>("t:missing").unwrap(), None);
    assert!(shared::delete("t:a").unwrap());
    assert!(!shared::delete("t:a").unwrap());
    assert_eq!(shared::get::<Vec<i32>>("t:a").unwrap(), None);
    shared::set("t:s", "x", 0).unwrap();
    assert!(matches!(
        shared::get::<i64>("t:s"),
        Err(SharedError::Codec(_))
    ));
}

/// Another process may store any i64: an overflowing increment is an error
/// and leaves the value as it was (before: panic in debug, wrap in release).
#[test]
fn overflowing_increment_is_an_error_and_keeps_the_value() {
    let _s = setup();
    shared::set("t:max", &i64::MAX, 0).unwrap();
    assert!(matches!(
        shared::increment("t:max", 1),
        Err(SharedError::Codec(_))
    ));
    assert_eq!(shared::get::<i64>("t:max").unwrap(), Some(i64::MAX));
    assert_eq!(shared::increment("t:max", -1).unwrap(), i64::MAX - 1);
    shared::delete("t:max").unwrap();
}

#[test]
fn ttl_expires() {
    let _serial = setup();
    shared::set("t:ttl", &1, 1).unwrap();
    assert_eq!(shared::get::<i32>("t:ttl").unwrap(), Some(1));
    std::thread::sleep(std::time::Duration::from_millis(2100));
    assert_eq!(shared::get::<i32>("t:ttl").unwrap(), None);
}

#[test]
fn limits_are_errors_not_corruption() {
    let _serial = setup();
    let long_key = "k".repeat(65);
    assert_eq!(
        shared::set(&long_key, &1, 0),
        Err(SharedError::KeyTooLong { len: 65, max: 64 })
    );
    let big = "v".repeat(300);
    assert!(matches!(
        shared::set("t:big", &big, 0),
        Err(SharedError::ValueTooLarge { .. })
    ));
    // Fill until some stripe is full; earlier keys must stay intact.
    let mut stored = Vec::new();
    let mut full = false;
    for i in 0..1000 {
        match shared::set(&format!("fill:{i}"), &i, 0) {
            Ok(()) => stored.push(i),
            Err(SharedError::Full) => {
                full = true;
                break;
            }
            Err(e) => panic!("{e}"),
        }
    }
    assert!(full, "a 4x64 store must fill up");
    for i in stored {
        assert_eq!(shared::get::<i32>(&format!("fill:{i}")).unwrap(), Some(i));
        shared::delete(&format!("fill:{i}")).unwrap();
    }
}

#[test]
fn nested_use_inside_update_is_refused() {
    let _serial = setup();
    let mut inner = None;
    shared::update("t:nest", 0, |v: Option<i32>| {
        inner = Some(shared::get::<i32>("t:nest"));
        v.unwrap_or(0) + 1
    })
    .unwrap();
    assert!(matches!(inner, Some(Err(SharedError::Unavailable(_)))));
}

#[test]
fn increments_are_atomic_across_threads() {
    let _serial = setup();
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..500 {
                    shared::increment("t:threads", 1).unwrap();
                }
            });
        }
    });
    assert_eq!(shared::get::<i64>("t:threads").unwrap(), Some(4000));
}

#[test]
fn increments_are_atomic_across_forked_processes() {
    let _serial = setup();
    shared::set("t:procs", &0, 0).unwrap(); // region exists before fork, as after MINIT
    let mut children = Vec::new();
    for _ in 0..6 {
        // SAFETY: the child only uses the store and exits with _exit.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0, "fork failed");
        if pid == 0 {
            let mut ok = true;
            for _ in 0..1000 {
                ok &= shared::increment("t:procs", 1).is_ok();
            }
            unsafe { libc::_exit(if ok { 0 } else { 1 }) };
        }
        children.push(pid);
    }
    for pid in children {
        let mut status = 0;
        unsafe { libc::waitpid(pid, &mut status, 0) };
        assert_eq!(status, 0);
    }
    assert_eq!(
        shared::get::<i64>("t:procs").unwrap(),
        Some(6000),
        "every worker sees one store"
    );
}

/// Robust mutexes (owner death detected by the kernel) exist on Linux only.
#[cfg(target_os = "linux")]
#[test]
fn lock_held_by_a_dead_process_is_taken_over() {
    let _serial = setup();
    shared::set("t:dead", &1, 0).unwrap();
    // A child takes the stripe lock inside update() and is killed mid-way.
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        let _ = shared::update("t:dead", 0, |v: Option<i32>| {
            unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
            v.unwrap_or(0)
        });
        unsafe { libc::_exit(0) };
    }
    let mut status = 0;
    unsafe { libc::waitpid(pid, &mut status, 0) };
    let before = shared::stats().unwrap().recovered_locks;
    // Must not hang: the dead owner's lock is reclaimed, and its stripe, which
    // it may have left half written, is cleared (the old value is gone).
    assert_eq!(shared::increment("t:dead", 1).unwrap(), 1);
    assert_eq!(shared::stats().unwrap().recovered_locks, before + 1);
    assert_eq!(
        shared::increment("t:dead", 1).unwrap(),
        2,
        "the lock works normally afterwards"
    );
}

/// Holds the stripe of "t:ns" inside update() for OXIDIZE_HOLD_MS, after
/// creating OXIDIZE_READY. Run by `live_holder_in_another_pid_namespace_is_never_robbed`.
#[test]
#[ignore]
fn helper_hold_lock() {
    let (Ok(ready), Ok(ms)) = (
        std::env::var("OXIDIZE_READY"),
        std::env::var("OXIDIZE_HOLD_MS"),
    ) else {
        return;
    };
    let _serial = setup();
    shared::update("t:ns", 0, |v: Option<i64>| {
        std::fs::write(&ready, b"1").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(ms.parse().unwrap()));
        v.unwrap_or(0) + 1
    })
    .unwrap();
}

/// Security review finding 11: the old lock word held the owner's pid and was
/// taken over when `kill(pid, 0)` failed. A holder in another PID namespace
/// (containers sharing /dev/shm via --ipc=container:) has a pid that does not
/// exist here, so a live holder in a long update() was robbed after 1024
/// yields: before the fix this test ended with 1 (the robbed increment lost),
/// now with 11.
#[test]
fn live_holder_in_another_pid_namespace_is_never_robbed() {
    let _serial = setup();
    shared::set("t:ns", &0, 0).unwrap();
    let ready = std::env::temp_dir().join(format!("oxidize-ns-ready-{}", std::process::id()));
    let _ = std::fs::remove_file(&ready);
    let exe = std::env::current_exe().unwrap();
    // A new user + PID namespace (same IPC namespace and /dev/shm); the holder
    // gets a high pid there that does not exist in ours.
    let child = std::process::Command::new("unshare")
        .args([
            "-rpf",
            "--mount-proc",
            "sh",
            "-c",
            "echo 77776 > /proc/sys/kernel/ns_last_pid 2>/dev/null; \"$0\" \"$@\" & wait $!",
        ])
        .arg(&exe)
        .args([
            "--ignored",
            "--exact",
            "helper_hold_lock",
            "--test-threads=1",
        ])
        .env("OXIDIZE_TEST_SHM", test_name())
        .env("OXIDIZE_READY", &ready)
        .env("OXIDIZE_HOLD_MS", "1500")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        eprintln!("skipped: unshare is not available");
        return;
    };
    let t0 = std::time::Instant::now();
    while !ready.exists() {
        if let Ok(Some(status)) = child.try_wait() {
            eprintln!("skipped: no unprivileged user/PID namespaces here ({status})");
            return;
        }
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(20),
            "the holder never took the lock"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let after_holder = shared::increment("t:ns", 10).unwrap();
    assert!(child.wait().unwrap().success());
    let _ = std::fs::remove_file(&ready);
    assert_eq!(after_holder, 11, "the increment waited for the live holder");
    assert_eq!(shared::get::<i64>("t:ns").unwrap(), Some(11));
}

/// Opens OXIDIZE_OPEN_NAME and checks the outcome against OXIDIZE_OPEN_EXPECT
/// ("ok" or a substring of the error). Run as a fresh process (REGION is per process).
#[test]
#[ignore]
fn helper_open() {
    let (Ok(name), Ok(expect)) = (
        std::env::var("OXIDIZE_OPEN_NAME"),
        std::env::var("OXIDIZE_OPEN_EXPECT"),
    ) else {
        return;
    };
    let r = shared::init_named(
        &name,
        SharedConfig {
            stripes: 2,
            slots_per_stripe: 4,
            key_max: 32,
            value_max: 64,
        },
    );
    match (expect.as_str(), r) {
        ("ok", r) => r.unwrap(),
        (needle, r) => {
            let e = r.unwrap_err().to_string();
            assert!(e.contains(needle), "{e}");
        }
    }
}

fn run_open(name: &str, expect: &str, mode: Option<&str>) -> bool {
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args(["--ignored", "--exact", "helper_open", "--test-threads=1"])
        .env("OXIDIZE_OPEN_NAME", name)
        .env("OXIDIZE_OPEN_EXPECT", expect)
        .env_remove("OXIDIZE_SHARED_MODE")
        .stdout(std::process::Stdio::null());
    if let Some(m) = mode {
        cmd.env("OXIDIZE_SHARED_MODE", m);
    }
    cmd.status().unwrap().success()
}

/// Maps an existing segment directly, as another local process could.
fn raw_map(name: &str, f: impl FnOnce(*mut u64)) {
    let c = std::ffi::CString::new(name).unwrap();
    unsafe {
        let fd = libc::shm_open(c.as_ptr(), libc::O_RDWR, 0);
        assert!(fd >= 0);
        let p = libc::mmap(
            std::ptr::null_mut(),
            4096,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            0,
        );
        libc::close(fd);
        assert_ne!(p, libc::MAP_FAILED);
        f(p.cast());
        libc::munmap(p, 4096);
    }
}

/// Security review finding 8a: an existing segment was opened read-write
/// without looking at its owner or mode, so a local user could pre-create it
/// world-writable (with a valid header) and read or poison the store. Before
/// the fix the second open succeeded.
#[test]
fn world_writable_segment_is_refused_unless_configured() {
    let _serial = setup();
    let name = format!("{}-squat", test_name());
    let _ = shared::unlink(&name);
    assert!(
        run_open(&name, "ok", None),
        "creates a valid segment (0600)"
    );
    let c = std::ffi::CString::new(name.as_str()).unwrap();
    unsafe {
        let fd = libc::shm_open(c.as_ptr(), libc::O_RDWR, 0);
        assert!(fd >= 0 && libc::fchmod(fd, 0o666) == 0);
        libc::close(fd);
    }
    assert!(
        run_open(&name, "refusing", None),
        "a world-writable segment is refused"
    );
    assert!(
        run_open(&name, "ok", Some("0666")),
        "unless every process is configured that way (dev setups)"
    );
    assert!(
        run_open(&name, "refusing", Some("0660")),
        "group mode does not cover o+w"
    );
    shared::unlink(&name).unwrap();
}

/// Finding 11: the lock layout changed (robust mutexes instead of pid words);
/// a segment of the old layout version is refused, not reinterpreted.
#[test]
fn older_layout_version_is_refused() {
    let _serial = setup();
    let name = format!("{}-v1", test_name());
    let _ = shared::unlink(&name);
    assert!(run_open(&name, "ok", None));
    raw_map(&name, |words| unsafe { words.add(1).write(1) });
    assert!(
        run_open(&name, "version 1", None),
        "an old segment is refused with its version"
    );
    shared::unlink(&name).unwrap();
}

/// Checks the default name in a fresh process (OXIDIZE_NAME_CASE).
#[test]
#[ignore]
fn helper_default_name() {
    let Ok(case) = std::env::var("OXIDIZE_NAME_CASE") else {
        return;
    };
    let project = std::path::PathBuf::from(std::env::var("OXIDIZE_NAME_PROJECT").unwrap());
    let expected = shared::name_for_project(&project);
    match case.as_str() {
        // Mode B server: from OXIDIZE_FRONT_CONTROLLER; the bundle's later hint agrees.
        "front" => {
            assert_eq!(shared::default_name(), expected);
            assert!(shared::set_project_dir(project.to_str().unwrap()));
            assert_eq!(shared::default_name(), expected);
        }
        // PHP: kernel.project_dir set by the bundle wins over the working directory.
        "project" => {
            assert!(shared::set_project_dir(project.to_str().unwrap()));
            assert_eq!(shared::default_name(), expected);
            assert!(
                !shared::set_project_dir("/somewhere/else"),
                "the first project wins"
            );
            assert_eq!(shared::default_name(), expected);
        }
        "explicit" => {
            assert!(!shared::set_project_dir(project.to_str().unwrap()));
            assert_eq!(shared::default_name(), "/explicit-name");
        }
        other => panic!("unknown case {other}"),
    }
}

/// Finding 8b: the default name was `/oxidize` for every app of a user on a
/// host; it is now derived from the project, the same for the mode B server
/// (front controller) and PHP (kernel.project_dir).
#[test]
fn default_name_is_derived_from_the_project() {
    let _serial = setup();
    let project = std::env::temp_dir().join(format!("oxidize-project-{}", std::process::id()));
    std::fs::create_dir_all(project.join("public")).unwrap();
    std::fs::write(project.join("composer.json"), "{}").unwrap();
    let run = |case: &str, env: &[(&str, String)]| {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--ignored",
            "--exact",
            "helper_default_name",
            "--test-threads=1",
        ])
        .env("OXIDIZE_NAME_CASE", case)
        .env("OXIDIZE_NAME_PROJECT", &project)
        .env_remove("OXIDIZE_SHARED_NAME")
        .env_remove("OXIDIZE_FRONT_CONTROLLER")
        .current_dir("/")
        .stdout(std::process::Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.status().unwrap().success()
    };
    let front = project.join("public/index.php").display().to_string();
    assert!(run("front", &[("OXIDIZE_FRONT_CONTROLLER", front)]));
    assert!(run("project", &[]));
    assert!(run(
        "explicit",
        &[("OXIDIZE_SHARED_NAME", "/explicit-name".into())]
    ));
    assert_ne!(shared::name_for_project(&project), "/oxidize");
    std::fs::remove_dir_all(&project).unwrap();
}

/// Helper run as a separate, unrelated process (not forked): opens the segment
/// by name and increments. Invoked by `unrelated_processes_share_by_name`.
#[test]
#[ignore]
fn helper_increment_by_name() {
    if std::env::var("OXIDIZE_TEST_SHM").is_err() {
        return;
    }
    let _serial = setup();
    for _ in 0..500 {
        shared::increment("t:unrelated", 1).unwrap();
    }
}

#[test]
fn unrelated_processes_share_by_name() {
    let _serial = setup();
    shared::set("t:unrelated", &0, 0).unwrap();
    let exe = std::env::current_exe().unwrap();
    let children: Vec<_> = (0..4)
        .map(|_| {
            std::process::Command::new(&exe)
                .args([
                    "--ignored",
                    "--exact",
                    "helper_increment_by_name",
                    "--test-threads=1",
                ])
                .env("OXIDIZE_TEST_SHM", test_name())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut c in children {
        assert!(c.wait().unwrap().success());
    }
    assert_eq!(
        shared::get::<i64>("t:unrelated").unwrap(),
        Some(2000),
        "spawned (not forked) processes share the store"
    );
}

/// Helpers for the layout test, run as fresh processes (REGION is per process).
#[test]
#[ignore]
fn helper_layout() {
    let (Ok(name), Ok(slots)) = (
        std::env::var("OXIDIZE_LAYOUT_NAME"),
        std::env::var("OXIDIZE_LAYOUT_SLOTS"),
    ) else {
        return;
    };
    let cfg = SharedConfig {
        stripes: 2,
        slots_per_stripe: slots.parse().unwrap(),
        key_max: 32,
        value_max: 64,
    };
    let expect_ok = std::env::var("OXIDIZE_LAYOUT_EXPECT").as_deref() == Ok("ok");
    let r = shared::init_named(&name, cfg);
    if expect_ok {
        r.unwrap();
    } else {
        let e = r.unwrap_err().to_string();
        assert!(e.contains("layout") || e.contains("needs"), "{e}");
    }
}

#[test]
fn mismatched_layout_is_refused() {
    let _serial = setup();
    let name = format!("{}-layout", test_name());
    let exe = std::env::current_exe().unwrap();
    let run = |slots: &str, expect: &str| {
        std::process::Command::new(&exe)
            .args(["--ignored", "--exact", "helper_layout", "--test-threads=1"])
            .env("OXIDIZE_LAYOUT_NAME", &name)
            .env("OXIDIZE_LAYOUT_SLOTS", slots)
            .env("OXIDIZE_LAYOUT_EXPECT", expect)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    assert!(run("16", "ok"), "creates the segment");
    assert!(run("16", "ok"), "same layout opens it");
    assert!(
        run("32", "err"),
        "a different layout is refused, not reinterpreted"
    );
    shared::unlink(&name).unwrap();
}

proptest! {
    #[test]
    fn roundtrip_any_json_value(key in "[a-z]{1,20}", v in proptest::collection::vec(any::<i64>(), 0..20)) {
        let _serial = setup();
        let key = format!("p:{key}");
        let len = serde_json::to_vec(&v).unwrap().len();
        match shared::set(&key, &v, 0) {
            Ok(()) => {
                prop_assert!(len <= 256);
                prop_assert_eq!(shared::get::<Vec<i64>>(&key).unwrap(), Some(v));
                shared::delete(&key).unwrap();
            }
            Err(SharedError::ValueTooLarge { len: l, max: 256 }) => prop_assert_eq!(l, len),
            Err(e) => prop_assert!(false, "unexpected {e}"),
        }
    }
}
