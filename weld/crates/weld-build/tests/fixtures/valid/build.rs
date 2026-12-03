fn main() {
    weld_build::ContainerBuilder::new()
        .parameter("app.port", 8080)
        .scan("src")
        .build();
}
