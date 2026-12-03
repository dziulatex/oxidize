fn main() {
    weld_build::ContainerBuilder::new()
        .scan("src")
        .build();
}
