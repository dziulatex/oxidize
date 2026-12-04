//! Mode B: the same handlers served natively by oxidize-server; every other
//! path (login, admin, the PHP twins) goes to php-fpm.
//!
//! `DEMO_NATIVE_DB=/app/data/database.sqlite` makes the handlers read the blog
//! tables with a native SQLite connection instead of Doctrine (see store.rs).

#[path = "../dates.rs"]
mod dates;
#[path = "../handlers.rs"]
mod handlers;
#[path = "../store.rs"]
mod store;

#[tokio::main]
async fn main() {
    let config = oxidize_server::Config::from_env().unwrap_or_else(|e| {
        eprintln!("symfony-demo-server: {e}");
        std::process::exit(2);
    });
    if let Some(path) = std::env::var("DEMO_NATIVE_DB")
        .ok()
        .filter(|p| !p.is_empty())
    {
        store::use_native(path);
    }
    if let Err(e) = oxidize_server::serve(config).await {
        eprintln!("symfony-demo-server: {e}");
        std::process::exit(1);
    }
}
