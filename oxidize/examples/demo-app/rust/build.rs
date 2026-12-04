//! Compiles the Weld container for the services in src/native.rs.

fn main() {
    weld_build::ContainerBuilder::new()
        .defaults(weld_build::Defaults {
            public: true,
            ..weld_build::Defaults::default()
        })
        .scan("src")
        .build();
}
