//! Resolution, folding and code generation, operator by operator.

use super::codegen::{emit, emit_argument, Emitter};
use super::resolve::{resolve, Context};
use super::Expr;
use crate::definition::{ContainerDefinition, Definition, EnvLookup, ParamValue};
use crate::error::BuildError;

struct Fake;

impl Emitter for Fake {
    fn getter(&self, id: &str) -> String {
        id.rsplit("::").next().unwrap().to_lowercase()
    }
    fn env(&self, l: &EnvLookup) -> String {
        format!("env!({})", l.name)
    }
}

fn container() -> ContainerDefinition {
    let mut c = ContainerDefinition::new("app");
    c.add(Definition::new("app::Mailer", "crate::Mailer"));
    c.add(Definition::new("app::Clock", "crate::Clock"));
    c.aliases
        .insert("app::Transport".into(), "app::Mailer".into());
    c.parameters.insert("name".into(), "Blog".into());
    c.parameters.insert("port".into(), ParamValue::Int(80));
    c.parameters.insert("ratio".into(), ParamValue::Float(0.5));
    c.parameters.insert("on".into(), ParamValue::Bool(true));
    c.parameters.insert("home".into(), "%env(HOME)%".into());
    c.parameters
        .insert("greeting".into(), "@='Hello ' ~ parameter('name')".into());
    c.parameters
        .insert("loop_a".into(), "@=parameter('loop_b')".into());
    c.parameters
        .insert("loop_b".into(), "@=parameter('loop_a')".into());
    c
}

fn res(src: &str) -> Result<Expr, BuildError> {
    let c = container();
    resolve(&Context::new(&c, "app::Consumer"), src)
}

/// Folded value of a constant expression.
fn val(src: &str) -> Expr {
    res(src).unwrap_or_else(|e| panic!("{src}: {e}"))
}

/// Rust code of an expression.
fn code(src: &str) -> String {
    emit(&val(src), &Fake)
}

fn err(src: &str) -> String {
    res(src).unwrap_err().to_string()
}

#[test]
fn arithmetic_folds_like_php() {
    assert_eq!(val("1 + 2 * 3"), Expr::Int(7));
    assert_eq!(val("10 - 4 - 3"), Expr::Int(3));
    assert_eq!(val("7 % 3"), Expr::Int(1));
    assert_eq!(val("6 / 3"), Expr::Int(2));
    assert_eq!(val("7 / 2"), Expr::Float(3.5));
    assert_eq!(val("2 ** 10"), Expr::Int(1024));
    assert_eq!(val("2 ** -1"), Expr::Float(0.5));
    assert_eq!(val("1.5 + 1"), Expr::Float(2.5));
    assert_eq!(val("-(2 + 3)"), Expr::Int(-5));
    assert_eq!(val("+4"), Expr::Int(4));
    assert_eq!(val("5 | 2"), Expr::Int(7));
    assert_eq!(val("6 & 3"), Expr::Int(2));
    assert_eq!(val("6 ^ 3"), Expr::Int(5));
    assert!(err("1 / 0").starts_with("Division by zero"));
    assert!(err("1 % 0").starts_with("Modulo by zero"));
    assert!(err("9223372036854775807 + 1").starts_with("Integer overflow"));
}

#[test]
fn comparison_logic_and_strings() {
    assert_eq!(val("1 == 1.0"), Expr::Bool(true));
    assert_eq!(val("'a' === 'a'"), Expr::Bool(true));
    assert_eq!(val("1 != 2"), Expr::Bool(true));
    assert_eq!(val("1 !== 1"), Expr::Bool(false));
    assert_eq!(
        val("2 < 3 and 3 <= 3 and 4 > 3 and 4 >= 5"),
        Expr::Bool(false)
    );
    assert_eq!(val("'abc' < 'abd'"), Expr::Bool(true));
    assert_eq!(val("not true or !false"), Expr::Bool(true));
    assert_eq!(val("0 || ''"), Expr::Bool(false));
    assert_eq!(val("'a' ~ 1 ~ true ~ null"), Expr::Str("a11".into()));
    assert_eq!(val("'weld' contains 'el'"), Expr::Bool(true));
    assert_eq!(
        val("'weld' starts with 'we' and 'weld' ends with 'ld'"),
        Expr::Bool(true)
    );
    assert_eq!(val("'Abc' matches '/^a/i'"), Expr::Bool(true));
    assert_eq!(val("'abc' matches '#^b#'"), Expr::Bool(false));
    assert!(err("'a' matches 'no delimiters'").starts_with("Invalid regular expression"));
    assert!(err("'a' matches '/(/'").starts_with("Invalid regular expression"));
}

#[test]
fn collections_ranges_conditionals_and_coalesce() {
    assert_eq!(val("2 in [1, 2, 3]"), Expr::Bool(true));
    assert_eq!(val("5 not in 1..4"), Expr::Bool(true));
    assert_eq!(
        val("1..3"),
        Expr::Array(vec![Expr::Int(1), Expr::Int(2), Expr::Int(3)])
    );
    assert_eq!(val("[10, 20][1]"), Expr::Int(20));
    assert_eq!(val("{a: 1, 'b': 2}['b']"), Expr::Int(2));
    assert_eq!(val("true ? 'y' : 'n'"), Expr::Str("y".into()));
    assert_eq!(val("0 ? 'y' : 'n'"), Expr::Str("n".into()));
    assert_eq!(val("'' ?: 'fallback'"), Expr::Str("fallback".into()));
    assert_eq!(val("'set' ?: 'fallback'"), Expr::Str("set".into()));
    assert_eq!(val("null ?? 3"), Expr::Int(3));
    assert_eq!(val("0 ?? 3"), Expr::Int(0));
}

#[test]
fn functions_resolve_to_container_items() {
    assert_eq!(
        val("service('app::Mailer')"),
        Expr::Service("app::Mailer".into())
    );
    assert_eq!(
        val("service('app::Transport')"),
        Expr::Service("app::Mailer".into()),
        "aliases resolve"
    );
    assert_eq!(
        val("service('crate::Clock')"),
        Expr::Service("app::Clock".into()),
        "class paths resolve"
    );
    assert_eq!(val("parameter('port') + 1"), Expr::Int(81));
    assert_eq!(val("parameter('ratio') * 2"), Expr::Float(1.0));
    assert_eq!(
        val("parameter('on') ? parameter('name') : ''"),
        Expr::Str("Blog".into())
    );
    assert_eq!(val("parameter('greeting')"), Expr::Str("Hello Blog".into()));
    assert!(matches!(val("parameter('home')"), Expr::Env(l) if l.name == "HOME"));
    assert!(matches!(val("env('int:PORT')"), Expr::Env(l) if l.name == "PORT"));
    assert_eq!(
        val("constant('app::limits::MAX')"),
        Expr::Constant("crate::limits::MAX".into())
    );
    assert_eq!(
        val("container.mailer()"),
        Expr::Service("app::Mailer".into())
    );
    assert!(matches!(val("container.has('x')"), Expr::GetAttr { .. }));
}

#[test]
fn resolution_errors() {
    assert_eq!(
        err("service('nope')"),
        "The service \"app::Consumer\" has a dependency on a non-existent service \"nope\"."
    );
    assert_eq!(
        err("parameter('nope')"),
        "The service \"app::Consumer\" has a dependency on a non-existent parameter \"nope\"."
    );
    assert_eq!(err("foo(1)"), "The function \"foo\" does not exist around position 1 for expression `foo(1)`. (service \"app::Consumer\")");
    assert!(err("1 + bar").starts_with("Variable \"bar\" is not valid around position 5"));
    assert!(err("arg(0)").contains("The function \"arg\" is not available here"));
    assert!(err("service('a', 'b')").contains("expects exactly 1 argument, 2 given"));
    assert!(err("service(1)").contains("expects a constant string argument"));
    assert!(err("env('yaml:X')").starts_with("Unsupported env var prefix \"yaml\""));
    assert_eq!(
        err("parameter('loop_a')"),
        "Circular reference detected for parameter \"loop_a\" (\"loop_a\" > \"loop_b\" > \"loop_a\")."
    );
    assert!(err("service('app::Mailer'))")
        .starts_with("Unexpected token \"punctuation\" of value \")\" around position 23"));
}

#[test]
fn code_generation() {
    assert_eq!(
        code("service('app::Mailer').send('x', 2)"),
        "self.mailer().send(\"x\", 2)"
    );
    assert_eq!(
        code("service('app::Mailer').name"),
        "self.mailer().name.clone()"
    );
    assert_eq!(
        code("service('app::Mailer')?.name"),
        "self.mailer().as_ref().map(|value| value.name.clone())"
    );
    assert_eq!(
        code("service('app::Clock').now() + 60"),
        "(self.clock().now() + 60)"
    );
    assert_eq!(
        code("service('app::Clock').now() ** 2"),
        "self.clock().now().pow(2)"
    );
    assert_eq!(
        code("service('app::Clock').now() in 1..5"),
        "((1..=5).contains(&self.clock().now()))"
    );
    assert_eq!(
        code("service('app::Clock').now() not in [1, 2]"),
        "(!::std::vec![1, 2].contains(&self.clock().now()))"
    );
    assert_eq!(
        code("env('X') ~ '!'"),
        "::std::format!(\"{}{}\", env!(X), \"!\")"
    );
    assert_eq!(
        code("not service('app::Mailer').ok()"),
        "(!::weld::expr::truthy(&self.mailer().ok()))"
    );
    assert_eq!(
        code("service('app::Mailer').ok() ? 1 : 2"),
        "(if ::weld::expr::truthy(&self.mailer().ok()) { 1 } else { 2 })"
    );
    assert_eq!(
        code("service('app::Mailer').find(1) ?? 0"),
        "self.mailer().find(1).unwrap_or_else(|| 0)"
    );
    assert_eq!(code("container.has('x')"), "self.has(\"x\")");
    assert_eq!(code("constant('crate::MAX') - 1"), "(crate::MAX - 1)");
    assert_eq!(
        code("{a: service('app::Clock').now()}"),
        "::std::collections::BTreeMap::from([(\"a\", self.clock().now())])"
    );
    assert!(code("env('X') matches '/^a/i'").contains("::weld::expr::Regex::new(\"(?i)^a\")"));
    assert!(code("env('X') starts with 'a'").ends_with(".starts_with(&*\"a\")"));
    // Strings passed as arguments go through `Into` (String, &str, Arc<str> ...).
    assert_eq!(
        emit_argument(&val("parameter('name') ~ '!'"), &Fake),
        "::core::convert::Into::into(\"Blog!\")"
    );
    assert_eq!(emit_argument(&val("parameter('port')"), &Fake), "80");
}

#[test]
fn service_references_are_collected() {
    let e = val("service('app::Mailer').x(service('app::Clock'), container.mailer())");
    assert_eq!(
        super::service_refs(&e),
        ["app::Mailer", "app::Clock", "app::Mailer"]
    );
}
