//! Mode A: the ported endpoints as a PHP extension (`libsymfony_demo_rust.so`),
//! loaded by php-fpm next to the Symfony Demo app.

mod dates;
mod handlers;
mod store;

oxidize_php::extension!();
