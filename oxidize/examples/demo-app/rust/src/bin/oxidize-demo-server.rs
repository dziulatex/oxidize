//! Mode B: the same handlers served natively; everything else goes to php-fpm.

#[path = "../bench.rs"]
mod bench;
#[path = "../bridges.rs"]
mod bridges;
#[path = "../files.rs"]
mod files;
#[path = "../handlers.rs"]
mod handlers;
#[path = "../native.rs"]
mod native;
#[path = "../scope_demo.rs"]
mod scope_demo;
#[path = "../security_demo.rs"]
mod security_demo;

weld::include_container!();

#[tokio::main]
async fn main() {
    let config = oxidize_server::Config::from_env().unwrap_or_else(|e| {
        eprintln!("oxidize-demo-server: {e}");
        std::process::exit(2);
    });
    // Services moved to Rust come from Weld; everything else still from PHP.
    let container = Container::new();
    let natives = oxidize::Natives::new()
        .provide::<dyn handlers::Greeter>(move || container.get::<dyn handlers::Greeter>());
    let config = if std::env::var("OXIDIZE_NATIVE_SERVICES").as_deref() == Ok("0") {
        config
    } else {
        config.with_natives(natives)
    };
    if let Err(e) = oxidize_server::serve(config).await {
        eprintln!("oxidize-demo-server: {e}");
        std::process::exit(1);
    }
}
