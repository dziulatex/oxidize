fn main() {
    weld_build::ContainerBuilder::new()
        .scan("src")
        .bundle(weld_orm_bundle::OrmBundle::default())
        .build();
}
