//! Mode A: the handlers as a PHP extension (`liboxidize_demo.so`).

mod bench;
mod bridges;
mod files;
mod handlers;
mod scope_demo;
// Runtime compatibility tests (oxidize/tests/*_e2e.sh, README "Runtimes").
mod runtimes;
// Used by the mode B server only (via the Weld container).
#[allow(dead_code)]
mod native;

oxidize_php::extension!();
