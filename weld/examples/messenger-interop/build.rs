//! Compiles the container; the messenger bundle tags `#[as_message_handler]` services.

fn main() {
    weld_build::ContainerBuilder::new()
        // Same defaults as the demo app's .env (Doctrine on SQLite).
        .parameter("interop.database_url", "sqlite:///var/interop.db")
        .parameter(
            "interop.rust_dsn",
            "doctrine://default?queue_name=interop_rust",
        )
        .parameter(
            "interop.php_dsn",
            "doctrine://default?queue_name=interop_php",
        )
        .parameter("interop.failed_dsn", "doctrine://default?queue_name=failed")
        .scan("src")
        .bundle(weld_messenger_bundle::MessengerBundle)
        .build();
}
