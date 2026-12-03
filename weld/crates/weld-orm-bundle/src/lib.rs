//! The weld-orm Weld bundle, used from a build script:
//!
//! ```ignore
//! // build.rs
//! weld_build::ContainerBuilder::new()
//!     .scan("src")
//!     .bundle(weld_orm_bundle::OrmBundle::default())       // URL from %env(DATABASE_URL)%
//!     // or: .bundle_with(OrmBundle::default(), OrmConfig { database_url: Some("%env(APP_DB)%".into()) })
//!     .build();
//! ```
//!
//! The container then has:
//!
//! | service | type | shared |
//! |---|---|---|
//! | `weld_orm::Database` | lazy connection pool from `%weld_orm.database_url%` | yes |
//! | `weld_orm::EntityManager` | a new unit of work per injection | no |
//!
//! `weld_orm.database_url` defaults to `%env(DATABASE_URL)%` (Symfony's variable); a value
//! set by the application with `.parameter(..)` before the bundle wins. Repositories become
//! services with a `#[service(shared = false)] impl` taking `Arc<EntityManager>` (see the
//! weld-orm README). Both services are public, so they can also be fetched from the
//! container directly.

use weld_build::{Bundle, ContainerBuilder};

/// The parameter holding the connection URL.
pub const URL_PARAMETER: &str = "weld_orm.database_url";

/// Typed configuration (Symfony: `doctrine.dbal.url`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrmConfig {
    /// The connection URL (a literal or `%env(..)%`); `None` keeps `%env(DATABASE_URL)%`.
    pub database_url: Option<String>,
}

/// The weld-orm bundle.
#[derive(Debug, Clone, Default)]
pub struct OrmBundle {
    config: OrmConfig,
}

impl Bundle for OrmBundle {
    type Config = OrmConfig;

    fn name(&self) -> &str {
        "weld_orm"
    }

    fn configure(&mut self, config: OrmConfig) {
        self.config = config;
    }

    fn register(&self, builder: &mut ContainerBuilder) {
        match &self.config.database_url {
            Some(url) => builder.set_parameter(URL_PARAMETER, url.as_str()),
            None => builder.parameter_default(URL_PARAMETER, "%env(DATABASE_URL)%"),
        }
        builder
            .register("weld_orm::Database")
            .factory("weld_orm::bundle::database")
            .param("url", URL_PARAMETER)
            .public(true);
        builder
            .register("weld_orm::EntityManager")
            .factory("weld_orm::bundle::entity_manager")
            .autowire("db", "weld_orm::Database")
            .shared(false)
            .public(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weld_build::MemTree;

    fn compile(builder: ContainerBuilder, app: &str) -> weld_build::Compiled {
        builder
            .crate_name("app")
            .scan_tree(MemTree::default().with("lib.rs", app))
            .compile()
            .unwrap()
    }

    const APP: &str = r#"
        use std::sync::Arc;
        use weld_orm::EntityManager;
        pub struct Orders;
        #[service(public = true, shared = false)]
        impl Orders { pub fn new(em: Arc<EntityManager>) -> Self { Orders } }
    "#;

    #[test]
    fn services_with_absolute_paths_autowired_from_app_code() {
        let c = compile(ContainerBuilder::new().bundle(OrmBundle::default()), APP);
        assert!(c.code.contains("::weld_orm::bundle::database(\n            ::weld::env::var(\"DATABASE_URL\").string(),\n        )"), "{}", c.code);
        assert!(c.code.contains(
            "::weld_orm::bundle::entity_manager(\n            self.database(),\n        )"
        ));
        assert!(c
            .code
            .contains("crate::Orders::new(\n            self.entity_manager(),\n        )"));
        assert!(!c.container.definitions["weld_orm::EntityManager"].shared);
        assert_eq!(c.container.bundles, ["weld_orm"]);
    }

    #[test]
    fn configured_url_and_app_parameter() {
        let config = OrmConfig {
            database_url: Some("%env(APP_DB)%".into()),
        };
        let c = compile(
            ContainerBuilder::new().bundle_with(OrmBundle::default(), config),
            APP,
        );
        assert!(c.code.contains("::weld::env::var(\"APP_DB\")"));
        let c = compile(
            ContainerBuilder::new()
                .parameter(URL_PARAMETER, "sqlite::memory:")
                .bundle(OrmBundle::default()),
            APP,
        );
        assert!(c.code.contains("\"sqlite::memory:\""));
    }
}
