fn main() {
    weld_build::ContainerBuilder::new()
        .parameter("app.port", "eighty")
        .scan("src")
        .build();
}
