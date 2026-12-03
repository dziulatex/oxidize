use blog::Container;

fn main() {
    let container = Container::new();
    let config = container.app_config();
    println!(
        "{} on port {} (debug: {})",
        config.name, config.port, config.debug
    );
    let (post, receipt) = container.blog().publish("Hello from Weld");
    println!("published #{} \"{}\" -> {receipt}", post.id, post.title);
    println!("services: {:?}", Container::SERVICE_IDS);
}
