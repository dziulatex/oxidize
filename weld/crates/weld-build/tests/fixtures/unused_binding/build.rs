fn main() {
    weld_build::ContainerBuilder::new()
        .bind("$admin_emial", weld_build::BindValue::Value("ops@example.com".into()))
        .scan("src")
        .build();
}
