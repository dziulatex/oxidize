//! Refuses PHP < 8.2 with a clear error before compiling (see build/php_version.rs).
//! The PHP binary is found like ext-php-rs finds it: `$PHP`, else `php` on PATH.

#[path = "build/php_version.rs"]
mod php_version;

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=PHP");
    println!("cargo:rerun-if-env-changed=PATH");
    println!("cargo:rerun-if-changed=build/php_version.rs");
    let php = std::env::var("PHP").unwrap_or_else(|_| "php".to_owned());
    let result = Command::new(&php)
        .args(["-n", "-r", "echo PHP_VERSION_ID;"])
        .output()
        .map_err(|e| format!("could not run `{php}`: {e}"))
        .and_then(|out| php_version::check(&String::from_utf8_lossy(&out.stdout)));
    if let Err(e) = result {
        println!("cargo::error={e}");
    }
}
