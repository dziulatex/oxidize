use super::*;
use crate::definition::{ArgKind, Constructor, ContainerDefinition};
use crate::{Compiled, MemTree};

/// A bundle in the crate `ext` providing a database, a mailer behind a trait, and a
/// registry of services tagged `ext.plugin` (autoconfigured from `#[ext_plugin]`).
#[derive(Default)]
struct ExtBundle {
    url: Option<String>,
}

#[derive(Default)]
struct ExtConfig {
    database_url: Option<String>,
}

impl Bundle for ExtBundle {
    type Config = ExtConfig;

    fn name(&self) -> &str {
        "ext"
    }

    fn configure(&mut self, config: ExtConfig) {
        self.url = config.database_url;
    }

    fn register(&self, b: &mut ContainerBuilder) {
        match &self.url {
            Some(url) => b.set_parameter("ext.url", url.as_str()),
            None => b.parameter_default("ext.url", "%env(DATABASE_URL)%"),
        }
        b.register("::ext::Db")
            .factory("ext::connect")
            .param("url", "ext.url");
        b.register("ext::SmtpMailer").autowire("db", "ext::Db");
        b.set_alias("ext::Mailer", "ext::SmtpMailer");
        b.register("ext::Unused").unit();
        b.register("ext::Plugins")
            .factory("ext::Plugins::collect")
            .tagged_iterator("all", "ext.plugin", "ext::Plugin")
            .lazy_tagged_iterator("lazy", "ext.plugin", "ext::Plugin")
            .public(true);
        b.autoconfigure_attribute(
            "ext_plugin",
            Tag::new("ext.plugin"),
            Some("plugins must be services"),
        );
    }
}

const APP: &str = r#"
    use std::sync::Arc;
    use ext::{Db, Mailer};
    pub struct Reports;
    #[service(public = true)]
    impl Reports { pub fn new(db: Arc<Db>, mailer: Arc<dyn Mailer>) -> Self { Reports } }
    #[service] #[derive(Default)] pub struct Audit;
    #[ext_plugin] impl Audit { pub fn run(&self) {} }
"#;

fn compile(builder: ContainerBuilder) -> Result<Compiled, String> {
    builder.compile().map_err(|e| e.to_string())
}

fn app(src: &str) -> ContainerBuilder {
    ContainerBuilder::new()
        .crate_name("app")
        .scan_tree(MemTree::default().with("lib.rs", src))
}

#[test]
fn external_services_are_autowired_from_app_code_with_absolute_paths() {
    let c = compile(app(APP).bundle(ExtBundle::default())).unwrap();
    let reports = &c.container.definitions["app::Reports"];
    let kinds: Vec<_> = reports.args().iter().map(|a| a.kind.clone()).collect();
    assert_eq!(
        kinds,
        [
            ArgKind::Service("ext::Db".into()),
            ArgKind::Service("ext::SmtpMailer".into())
        ]
    );
    assert!(
        c.code.contains(
            "::ext::connect(\n            ::weld::env::var(\"DATABASE_URL\").string(),\n        )"
        ),
        "{}",
        c.code
    );
    assert!(c.code.contains("::std::sync::Arc<::ext::Db>"));
    assert!(c
        .code
        .contains("::ext::SmtpMailer::new(\n            self.db(),\n        )"));
    assert_eq!(c.container.bundles, ["ext"]);
}

#[test]
fn private_bundle_services_are_kept_when_used_and_removed_otherwise() {
    let c = compile(app(APP).bundle(ExtBundle::default()))
        .unwrap()
        .container;
    assert!(c.definitions.contains_key("ext::Db") && c.definitions.contains_key("ext::SmtpMailer"));
    assert!(!c.definitions.contains_key("ext::Unused"));
    assert!(c.definitions["ext::Plugins"].is_public());
}

#[test]
fn typed_configuration_and_parameter_defaults() {
    let configured = compile(app(APP).bundle_with(
        ExtBundle::default(),
        ExtConfig {
            database_url: Some("sqlite::memory:".into()),
        },
    ));
    assert!(configured.unwrap().code.contains(
        "::ext::connect(\n            ::core::convert::Into::into(\"sqlite::memory:\"),"
    ));
    // An application parameter set before the bundle wins over the bundle's default.
    let app_value = compile(
        app(APP)
            .parameter("ext.url", "pg://app")
            .bundle(ExtBundle::default()),
    )
    .unwrap();
    assert!(app_value.code.contains("\"pg://app\""));
}

#[test]
fn attribute_autoconfiguration_tags_services_and_feeds_the_iterator() {
    let c = compile(app(APP).bundle(ExtBundle::default())).unwrap();
    assert!(
        c.code
            .contains("::weld::ServiceIterator::<dyn ::ext::Plugin>::new(::std::vec!["),
        "{}",
        c.code
    );
    let c = c.container;
    assert_eq!(
        c.definitions["app::Audit"].tags,
        vec![Tag::new("ext.plugin")]
    );
    let Constructor::Function { args, .. } = &c.definitions["ext::Plugins"].constructor else {
        panic!()
    };
    assert_eq!(
        args[0].kind,
        ArgKind::ServiceList {
            elem: ElemType {
                text: "dyn ::ext::Plugin".into(),
                ty: TypeRef::Dyn("ext::Plugin".into())
            },
            ids: vec!["app::Audit".into()],
            lazy: false,
        }
    );
    assert!(
        matches!(&args[1].kind, ArgKind::ServiceList { ids, lazy: true, .. } if *ids == ["app::Audit"]),
        "{:?}",
        args[1]
    );
    let err = compile(
        app("pub struct Lonely;\n#[ext_plugin] impl Lonely {}\n").bundle(ExtBundle::default()),
    )
    .unwrap_err();
    assert!(err.contains("\"app::Lonely\" has #[ext_plugin] but is not a service; add #[service] (plugins must be services)."), "{err}");
}

#[test]
fn the_application_may_redefine_a_bundle_service() {
    let src = format!("{APP}\npub mod ext_override {{}}\n");
    // The app defines ext::SmtpMailer itself through a factory returning that type.
    let src = format!("{src}\n#[service] pub fn mailer() -> ext::SmtpMailer {{ todo!() }}\n");
    let c = compile(app(&src).bundle(ExtBundle::default()))
        .unwrap()
        .container;
    assert!(
        matches!(&c.definitions["ext::SmtpMailer"].constructor, Constructor::Function { path, .. } if path == "crate::mailer")
    );
}

#[test]
fn duplicate_bundles_and_reported_errors_fail_the_build() {
    struct Failing;
    impl Bundle for Failing {
        type Config = ();
        fn name(&self) -> &str {
            "failing"
        }
        fn register(&self, b: &mut ContainerBuilder) {
            b.report(BuildError::Config("failing: bad configuration".into()));
        }
    }
    let err = compile(
        app(APP)
            .bundle(ExtBundle::default())
            .bundle(ExtBundle::default()),
    )
    .unwrap_err();
    assert!(err.contains("bundle \"ext\" is registered twice"), "{err}");
    assert!(compile(app("").bundle(Failing))
        .unwrap_err()
        .contains("failing: bad configuration"));
}

#[test]
fn bundle_compiler_passes_run_by_priority_before_builtins() {
    struct Mark(&'static str);
    impl CompilerPass for Mark {
        fn process(&mut self, c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
            let order = match c.parameters.get("order") {
                Some(ParamValue::String(s)) => format!("{s},{}", self.0),
                _ => self.0.to_owned(),
            };
            c.parameters
                .insert("order".into(), ParamValue::String(order));
            Ok(())
        }
    }
    struct Passes;
    impl Bundle for Passes {
        type Config = ();
        fn name(&self) -> &str {
            "passes"
        }
        fn register(&self, b: &mut ContainerBuilder) {
            b.add_pass(Mark("low"), -5);
            b.add_pass(Mark("high"), 50);
        }
    }
    let c = compile(app("").bundle(Passes)).unwrap().container;
    assert_eq!(c.parameters["order"], ParamValue::String("high,low".into()));
}
