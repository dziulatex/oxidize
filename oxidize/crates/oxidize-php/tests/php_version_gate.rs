//! The build-time PHP version gate (build/php_version.rs). The end-to-end
//! check, a build against real PHP 8.1 headers failing with this message, is
//! `make oxidize-php-gate` (CI job "PHP 8.1 is refused at build time").

#[path = "../build/php_version.rs"]
mod php_version;

use php_version::{check, MIN_PHP_VERSION_ID};

#[test]
fn accepts_php_8_2_and_later() {
    assert_eq!(MIN_PHP_VERSION_ID, 80200);
    assert_eq!(check("80200"), Ok(80200));
    assert_eq!(check("80314\n"), Ok(80314));
    assert_eq!(check("80428"), Ok(80428));
    assert_eq!(check("90000"), Ok(90000));
}

#[test]
fn refuses_php_8_1_with_the_version_in_the_message() {
    let err = check("80199").unwrap_err();
    assert!(err.contains("needs PHP >= 8.2, found PHP 8.1.99"), "{err}");
    let err = check("80133").unwrap_err();
    assert!(
        err.contains("found PHP 8.1.33 (PHP_VERSION_ID 80133)"),
        "{err}"
    );
    assert!(check("70433").unwrap_err().contains("found PHP 7.4.33"));
}

#[test]
fn refuses_output_that_is_not_a_version_id() {
    for out in ["", "Could not open input file", "8.2.0", "-80200"] {
        let err = check(out).unwrap_err();
        assert!(
            err.contains("could not read PHP_VERSION_ID"),
            "{out:?}: {err}"
        );
    }
}

/// The headers this crate was compiled against agree with the gate.
#[test]
fn compiled_against_php_8_2_or_later() {
    assert!(ext_php_rs::ffi::ZEND_MODULE_API_NO >= 20220829);
}
