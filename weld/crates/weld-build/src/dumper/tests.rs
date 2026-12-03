use super::*;
use crate::definition::{ArgKind, Argument, Constructor, EnvCast, EnvLookup, EnvStep, TraitImpl};

fn arg(name: &str, kind: ArgKind) -> Argument {
    Argument {
        name: name.into(),
        type_text: String::new(),
        kind,
    }
}

fn sample() -> ContainerDefinition {
    let mut c = ContainerDefinition::new("app");
    c.parameters.insert("app.name".into(), "Blog".into());
    c.parameters
        .insert("app.env".into(), "%env(APP_ENV)%".into());
    c.add(Definition::new(
        "app::transport::Smtp",
        "crate::transport::Smtp",
    ));
    let mut mailer = Definition::new("app::Mailer", "crate::Mailer");
    mailer.shared = false;
    mailer.constructor = Constructor::Method {
        name: "new".into(),
        args: vec![
            arg("t", ArgKind::Service("app::transport::Smtp".into())),
            arg(
                "name",
                ArgKind::Value(ParamValue::String("Blog \"x\"".into())),
            ),
            arg(
                "port",
                ArgKind::Env(EnvLookup {
                    name: "PORT".into(),
                    cast: EnvCast::Int,
                    steps: vec![EnvStep::Default("80".into())],
                }),
            ),
            arg("ratio", ArgKind::Value(ParamValue::Float(0.5))),
        ],
    };
    c.add(mailer);
    let mut repo = Definition::new("app::Repo", "crate::Repo");
    repo.constructor = Constructor::Default;
    c.add(repo);
    c.trait_impls.push(TraitImpl {
        trait_path: "crate::Transport".into(),
        type_path: "crate::transport::Smtp".into(),
        alias: None,
    });
    c.aliases
        .insert("app::Transport".into(), "app::transport::Smtp".into());
    for d in c.definitions.values_mut() {
        d.public = Some(true);
    }
    c
}

#[test]
fn dumps_getters_constructors_and_provides() {
    let code = sample().dump_for_test();
    for needle in [
        "s_smtp: ::std::sync::OnceLock<::std::sync::Arc<crate::transport::Smtp>>,",
        "pub fn mailer(&self) -> ::std::sync::Arc<crate::Mailer> {\n        ::std::sync::Arc::new(self.build_mailer())",
        "crate::Mailer::new(\n            self.smtp(),\n            ::core::convert::Into::into(\"Blog \\\"x\\\"\"),\n            ::weld::env::var(\"PORT\").or_default(\"80\").int(),\n            0.5,\n        )",
        "<crate::Repo as ::core::default::Default>::default()",
        "::std::sync::Arc::clone(self.s_smtp.get_or_init(|| ::std::sync::Arc::new(self.build_smtp())))",
        "impl ::weld::Provide<dyn crate::Transport> for ContainerServices",
        "(\"app::Transport\", \"app::transport::Smtp\"),",
        "\"app.name\" => ::core::option::Option::Some(::weld::Parameter::String(\"Blog\")),",
    ] {
        assert!(code.contains(needle), "missing:\n{needle}\n---\n{code}");
    }
    assert!(
        !code.contains("s_mailer"),
        "non-shared services have no cache field"
    );
    assert!(
        !code.contains("\"app.env\" =>"),
        "env parameters are not listed"
    );
    // Must be valid Rust.
    syn::parse_file(&code).expect("generated code parses");
}

#[test]
fn getter_names_disambiguate_and_avoid_reserved() {
    let mut c = ContainerDefinition::new("app");
    for (id, class) in [
        ("app::a::Client", "crate::a::Client"),
        ("app::b::Client", "crate::b::Client"),
        ("app::New", "crate::New"),
        ("app::HTTPServer", "crate::HTTPServer"),
    ] {
        c.add(Definition::new(id, class));
    }
    let d = RustDumper::new(&c);
    assert_eq!(d.getter("app::a::Client"), Some("a_client"));
    assert_eq!(d.getter("app::b::Client"), Some("b_client"));
    assert_eq!(d.getter("app::New"), Some("new_service"));
    assert_eq!(d.getter("app::HTTPServer"), Some("http_server"));
}

#[test]
fn snake_case() {
    assert_eq!(snake("Mailer"), "mailer");
    assert_eq!(snake("SmtpTransport"), "smtp_transport");
    assert_eq!(snake("HTTPClientFactory"), "http_client_factory");
    assert_eq!(snake("Oauth2Client"), "oauth2_client");
}

#[test]
fn special_floats_are_valid_rust() {
    assert_eq!(float_literal(f64::NAN), "::core::primitive::f64::NAN");
    assert_eq!(
        float_literal(f64::NEG_INFINITY),
        "-::core::primitive::f64::INFINITY"
    );
    assert_eq!(float_literal(1.0), "1.0");
}

impl ContainerDefinition {
    fn dump_for_test(&self) -> String {
        RustDumper::new(self).dump()
    }
}

#[test]
fn visibility_and_synthetic_services() {
    let mut c = sample();
    c.definitions.get_mut("app::Repo").unwrap().public = Some(false);
    let mut req = Definition::new("app::Req", "crate::Req");
    req.synthetic = true;
    c.add(req);
    let code = c.dump_for_test();
    assert!(
        code.contains("    fn repo(&self)"),
        "private getter is not pub"
    );
    assert!(
        !code.contains("impl ::weld::Provide<crate::Repo>"),
        "no typed access to private services"
    );
    assert!(code.contains(
        "pub const PRIVATE_IDS: &'static [&'static str] = &[\n        \"app::Repo\",\n    ];"
    ));
    assert!(code.contains("pub fn set_req(&self, service: ::std::sync::Arc<crate::Req>)"));
    assert!(code.contains("You have requested a synthetic service (\\\"app::Req\\\")."));
    assert!(!code.contains("fn build_req"));
    syn::parse_file(&code).expect("generated code parses");
}
