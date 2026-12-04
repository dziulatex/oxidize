//! The PHP version gate shared by `build.rs` and `tests/php_version_gate.rs`.
//!
//! oxidize-php reads PHP arrays in the PHP >= 8.2 layout (packed arrays store
//! bare zvals in `arPacked`) and the bundle requires PHP >= 8.2, so older
//! headers are refused before compiling instead of failing on a missing field.

/// `PHP_VERSION_ID` of the oldest supported PHP (8.2.0).
pub const MIN_PHP_VERSION_ID: u32 = 80200;

/// Checks the output of `php -r 'echo PHP_VERSION_ID;'`.
pub fn check(output: &str) -> Result<u32, String> {
    let id: u32 = output
        .trim()
        .parse()
        .map_err(|_| format!("could not read PHP_VERSION_ID from `{}`", output.trim()))?;
    if id < MIN_PHP_VERSION_ID {
        return Err(format!(
            "oxidize-php needs PHP >= 8.2, found PHP {}.{}.{} (PHP_VERSION_ID {id}); \
             point the PHP and PHP_CONFIG environment variables at a PHP 8.2+ install",
            id / 10000,
            id / 100 % 100,
            id % 100
        ));
    }
    Ok(id)
}
