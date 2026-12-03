//! The shared store: semantics, limits, and atomicity across forked processes
//! (which is how php-fpm workers share it in mode A).

use oxidize::shared::{self, SharedConfig, SharedError};
use proptest::prelude::*;

/// One segment per test process, removed by the last test (see unlink_at_exit).
fn test_name() -> String {
    std::env::var("OXIDIZE_TEST_SHM").unwrap_or_else(|_| format!("/oxidize-test-{}", std::process::id()))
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
    let _ = shared::init_named(&test_name(), SharedConfig { stripes: 4, slots_per_stripe: 64, key_max: 64, value_max: 256 });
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
    assert!(matches!(shared::get::<i64>("t:s"), Err(SharedError::Codec(_))));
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
    assert_eq!(shared::set(&long_key, &1, 0), Err(SharedError::KeyTooLong { len: 65, max: 64 }));
    let big = "v".repeat(300);
    assert!(matches!(shared::set("t:big", &big, 0), Err(SharedError::ValueTooLarge { .. })));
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
    assert_eq!(shared::get::<i64>("t:procs").unwrap(), Some(6000), "every worker sees one store");
}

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
    // Must not hang: the dead owner's lock is reclaimed.
    assert_eq!(shared::increment("t:dead", 1).unwrap(), 2);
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
                .args(["--ignored", "--exact", "helper_increment_by_name", "--test-threads=1"])
                .env("OXIDIZE_TEST_SHM", test_name())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut c in children {
        assert!(c.wait().unwrap().success());
    }
    assert_eq!(shared::get::<i64>("t:unrelated").unwrap(), Some(2000), "spawned (not forked) processes share the store");
}

/// Helpers for the layout test, run as fresh processes (REGION is per process).
#[test]
#[ignore]
fn helper_layout() {
    let (Ok(name), Ok(slots)) = (std::env::var("OXIDIZE_LAYOUT_NAME"), std::env::var("OXIDIZE_LAYOUT_SLOTS")) else {
        return;
    };
    let cfg = SharedConfig { stripes: 2, slots_per_stripe: slots.parse().unwrap(), key_max: 32, value_max: 64 };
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
    assert!(run("32", "err"), "a different layout is refused, not reinterpreted");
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
